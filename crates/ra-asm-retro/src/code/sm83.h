/* The SM83 of the Game Boy for a host's compiler: what the statements of the C call. */
#define IO(low) U8(0xff00 + (uint8_t)(low))
void STOP(uint8_t v);

static inline void flags(bool z, bool n, bool h, bool c) { Z = z; N = n; HC = h; CY = c; }

static inline void add(uint8_t v, bool c) {
    int all = A + v + c;
    flags((uint8_t)all == 0, 0, (A & 15) + (v & 15) + c > 15, all > 0xff);
    A = (uint8_t)all;
}
static inline uint8_t sub(uint8_t a, uint8_t v, bool c) {
    int all = a - v - c;
    flags((uint8_t)all == 0, 1, (a & 15) - (v & 15) - c < 0, all < 0);
    return (uint8_t)all;
}
#define ADD(v) add(v, 0)
#define ADC(v) add(v, CY)
#define SUB(v) (A = sub(A, v, 0))
#define SBC(v) (A = sub(A, v, CY))
#define CMP(a, v) ((void)sub(a, v, 0))
static inline void AND(uint8_t v) { A &= v; flags(A == 0, 0, 1, 0); }
static inline void OR(uint8_t v) { A |= v; flags(A == 0, 0, 0, 0); }
static inline void XOR(uint8_t v) { A ^= v; flags(A == 0, 0, 0, 0); }

static inline uint8_t inc(uint8_t v) { v++; flags(v == 0, 0, (v & 15) == 0, CY); return v; }
static inline uint8_t dec(uint8_t v) { v--; flags(v == 0, 1, (v & 15) == 15, CY); return v; }
#define INC(place) CHANGE(place, inc)
#define DEC(place) CHANGE(place, dec)

static inline uint8_t rlc(uint8_t v) { bool c = v >> 7; v = (uint8_t)(v << 1 | c); flags(v == 0, 0, 0, c); return v; }
static inline uint8_t rrc(uint8_t v) { bool c = v & 1; v = (uint8_t)(v >> 1 | c << 7); flags(v == 0, 0, 0, c); return v; }
static inline uint8_t rl(uint8_t v) { bool c = v >> 7; v = (uint8_t)(v << 1 | CY); flags(v == 0, 0, 0, c); return v; }
static inline uint8_t rr(uint8_t v) { bool c = v & 1; v = (uint8_t)(v >> 1 | CY << 7); flags(v == 0, 0, 0, c); return v; }
static inline uint8_t sla(uint8_t v) { bool c = v >> 7; v = (uint8_t)(v << 1); flags(v == 0, 0, 0, c); return v; }
static inline uint8_t sra(uint8_t v) { bool c = v & 1; v = (uint8_t)((int8_t)v >> 1); flags(v == 0, 0, 0, c); return v; }
static inline uint8_t srl(uint8_t v) { bool c = v & 1; v >>= 1; flags(v == 0, 0, 0, c); return v; }
static inline uint8_t swap(uint8_t v) { v = (uint8_t)(v << 4 | v >> 4); flags(v == 0, 0, 0, 0); return v; }
#define RLC(place) CHANGE(place, rlc)
#define RRC(place) CHANGE(place, rrc)
#define RL(place) CHANGE(place, rl)
#define RR(place) CHANGE(place, rr)
#define SLA(place) CHANGE(place, sla)
#define SRA(place) CHANGE(place, sra)
#define SRL(place) CHANGE(place, srl)
#define SWAP(place) CHANGE(place, swap)
static inline void RLCA(void) { RLC(A); Z = 0; }
static inline void RRCA(void) { RRC(A); Z = 0; }
static inline void RLA(void) { RL(A); Z = 0; }
static inline void RRA(void) { RR(A); Z = 0; }

static inline void TEST_BIT(uint8_t v, int n) { flags(!BIT(v, n), 0, 1, CY); }
static inline void CPL(void) { A = (uint8_t)~A; N = HC = 1; }
static inline void SCF(void) { N = HC = 0; CY = 1; }
static inline void CCF(void) { N = HC = 0; CY = !CY; }

static inline void DAA(void) {
    uint8_t a = A;
    bool c = CY;
    if (!N) {
        if (c || A > 0x99) { a += 0x60; c = 1; }
        if (HC || (A & 15) > 9) a += 6;
    } else {
        if (c) a -= 0x60;
        if (HC) a -= 6;
    }
    A = a;
    flags(a == 0, N, 0, c);
}

static inline void ADD_HL(uint16_t v) {
    int all = HL + v;
    flags(Z, 0, (HL & 0xfff) + (v & 0xfff) > 0xfff, all > 0xffff);
    HL = (uint16_t)all;
}
static inline uint16_t SP_PLUS(uint8_t v) {
    flags(0, 0, (SP & 15) + (v & 15) > 15, (SP & 255) + v > 255);
    return (uint16_t)(SP + (int8_t)v);
}
#define ADD_SP(v) (SP = SP_PLUS(v))

static inline uint16_t AF(void) { return (uint16_t)(A << 8 | Z << 7 | N << 6 | HC << 5 | CY << 4); }
static inline void SET_AF(uint16_t v) { A = v >> 8; flags(v >> 7 & 1, v >> 6 & 1, v >> 5 & 1, v >> 4 & 1); }
