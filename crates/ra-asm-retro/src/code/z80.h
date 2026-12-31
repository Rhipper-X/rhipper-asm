/* The Z80 for a host's compiler: what the statements of the C call. */
extern bool S, PV;
extern uint8_t I, R;
extern Pair ix, iy;
/* The other set of registers. */
extern Pair other[4];
#define IX ix.pair
#define IXH ix.half.high
#define IXL ix.half.low
#define IY iy.pair
#define IYH iy.half.high
#define IYL iy.half.low

/* A port has 16 bits: a number is its low half, with A in the high one, and C is all of BC. */
uint8_t port_in(uint16_t port);
void port_out(uint16_t port, uint8_t v);
#define PORT(port) (uint16_t)(#port[0] == 'b' ? BC : (A << 8 | (uint8_t)(port)))
#define IN(port) port_in(PORT(port))
#define OUT(port, v) port_out(PORT(port), v)
void IM(int how);
void LOAD_I(void);
void LOAD_R(void);
#define NOP_IX() NOP()
#define NOP_IY() NOP()
#define RETURN_NMI() return

static inline bool even(uint8_t v) { v ^= v >> 4; v ^= v >> 2; v ^= v >> 1; return !(v & 1); }
static inline uint8_t told(uint8_t v) { S = v >> 7; Z = v == 0; return v; }
static inline uint8_t logic(uint8_t v, bool h) { told(v); PV = even(v); HC = h; N = CY = 0; return v; }

static inline void add(uint8_t v, bool c) {
    int all = A + v + c;
    uint8_t r = (uint8_t)all;
    told(r); HC = (A ^ v ^ r) >> 4 & 1; PV = ((A ^ r) & (v ^ r)) >> 7; N = 0; CY = all > 0xff;
    A = r;
}
static inline uint8_t sub(uint8_t a, uint8_t v, bool c) {
    int all = a - v - c;
    uint8_t r = (uint8_t)all;
    told(r); HC = (a ^ v ^ r) >> 4 & 1; PV = ((a ^ v) & (a ^ r)) >> 7; N = 1; CY = all < 0;
    return r;
}
#define ADD(v) add(v, 0)
#define ADC(v) add(v, CY)
#define SUB(v) (A = sub(A, v, 0))
#define SBC(v) (A = sub(A, v, CY))
#define CMP(a, v) ((void)sub(a, v, 0))
#define AND(v) (A = logic(A & (v), 1))
#define OR(v) (A = logic(A | (v), 0))
#define XOR(v) (A = logic(A ^ (v), 0))
static inline void NEG(void) { A = sub(0, A, 0); }

static inline uint8_t inc(uint8_t v) { v++; told(v); HC = (v & 15) == 0; PV = v == 0x80; N = 0; return v; }
static inline uint8_t dec(uint8_t v) { v--; told(v); HC = (v & 15) == 15; PV = v == 0x7f; N = 1; return v; }
#define INC(place) CHANGE(place, inc)
#define DEC(place) CHANGE(place, dec)

static inline uint8_t moved(uint8_t v, bool c) { logic(v, 0); CY = c; return v; }
static inline uint8_t rlc(uint8_t v) { return moved((uint8_t)(v << 1 | v >> 7), v >> 7); }
static inline uint8_t rrc(uint8_t v) { return moved((uint8_t)(v >> 1 | v << 7), v & 1); }
static inline uint8_t rl(uint8_t v) { return moved((uint8_t)(v << 1 | CY), v >> 7); }
static inline uint8_t rr(uint8_t v) { return moved((uint8_t)(v >> 1 | CY << 7), v & 1); }
static inline uint8_t sla(uint8_t v) { return moved((uint8_t)(v << 1), v >> 7); }
static inline uint8_t sra(uint8_t v) { return moved((uint8_t)((int8_t)v >> 1), v & 1); }
static inline uint8_t sll(uint8_t v) { return moved((uint8_t)(v << 1 | 1), v >> 7); }
static inline uint8_t srl(uint8_t v) { return moved(v >> 1, v & 1); }
/* These give the new value, for the forms that have it in a register too. */
static inline uint8_t changed(uint8_t *at, uint8_t v) { return *at = v; }
#define TURN(place, how) ({ uint8_t *at_ = &(place); changed(at_, how(*at_)); })
#define RLC(place) TURN(place, rlc)
#define RRC(place) TURN(place, rrc)
#define RL(place) TURN(place, rl)
#define RR(place) TURN(place, rr)
#define SLA(place) TURN(place, sla)
#define SRA(place) TURN(place, sra)
#define SLL(place) TURN(place, sll)
#define SRL(place) TURN(place, srl)
#define A_TURN(how) do { bool s = S, z = Z, p = PV; A = how(A); S = s; Z = z; PV = p; } while (0)
static inline void RLCA(void) { A_TURN(rlc); }
static inline void RRCA(void) { A_TURN(rrc); }
static inline void RLA(void) { A_TURN(rl); }
static inline void RRA(void) { A_TURN(rr); }

static inline void TEST_BIT(uint8_t v, int n) { v &= (uint8_t)(1 << n); S = v >> 7; Z = PV = v == 0; HC = 1; N = 0; }
static inline void CPL(void) { A = (uint8_t)~A; N = HC = 1; }
static inline void SCF(void) { N = HC = 0; CY = 1; }
static inline void CCF(void) { N = 0; HC = CY; CY = !CY; }
static inline void DAA(void) {
    uint8_t by = 0, a = A;
    if (HC || (a & 15) > 9) by = 6;
    if (CY || a > 0x99) { by |= 0x60; CY = 1; }
    HC = N ? HC && (a & 15) < 6 : (a & 15) > 9;
    A = told((uint8_t)(N ? a - by : a + by));
    PV = even(A);
}

static inline uint16_t add16(uint16_t a, uint16_t v) {
    int all = a + v;
    HC = (a ^ v ^ all) >> 12 & 1; N = 0; CY = all > 0xffff;
    return (uint16_t)all;
}
#define ADD_HL(v) (HL = add16(HL, v))
#define ADD_IX(v) (IX = add16(IX, v))
#define ADD_IY(v) (IY = add16(IY, v))
static inline void told16(uint16_t a, uint16_t v, int all) {
    HL = (uint16_t)all;
    S = HL >> 15; Z = HL == 0; HC = (a ^ v ^ all) >> 12 & 1; CY = all >> 16 & 1;
}
static inline void ADC_HL(uint16_t v) { uint16_t a = HL; told16(a, v, a + v + CY); PV = ((a ^ HL) & (v ^ HL)) >> 15; N = 0; }
static inline void SBC_HL(uint16_t v) { uint16_t a = HL; told16(a, v, a - v - CY); PV = ((a ^ v) & (a ^ HL)) >> 15; N = 1; }

static inline uint8_t in_flags(uint8_t v) { bool c = CY; logic(v, 0); CY = c; return v; }
#define IN_TO(r) (r = in_flags(port_in(BC)))
#define IN_FLAGS() ((void)in_flags(port_in(BC)))

static inline void RRD(void) { uint8_t v = U8(HL); U8(HL) = (uint8_t)(A << 4 | v >> 4); A = in_flags((A & 0xf0) | (v & 15)); }
static inline void RLD(void) { uint8_t v = U8(HL); U8(HL) = (uint8_t)(v << 4 | (A & 15)); A = in_flags((A & 0xf0) | v >> 4); }

static inline uint16_t AF(void) { return (uint16_t)(A << 8 | S << 7 | Z << 6 | HC << 4 | PV << 2 | N << 1 | CY); }
static inline void SET_AF(uint16_t v) {
    A = v >> 8; S = v >> 7 & 1; Z = v >> 6 & 1; HC = v >> 4 & 1; PV = v >> 2 & 1; N = v >> 1 & 1; CY = v & 1;
}
#define SWAP(a, b) do { uint16_t v_ = a; a = b; b = v_; } while (0)
static inline void SWAP_AF(void) { uint16_t v = AF(); SET_AF(other[0].pair); other[0].pair = v; }
static inline void EXX(void) { SWAP(BC, other[1].pair); SWAP(DE, other[2].pair); SWAP(HL, other[3].pair); }
#define SWAP_TOP(r) do { uint16_t v_ = U16(SP); U16(SP) = r; r = v_; } while (0)

static inline void copy(int by) { U8(DE) = U8(HL); HL += by; DE += by; BC--; PV = BC != 0; HC = N = 0; }
static inline void LDI(void) { copy(1); }
static inline void LDD(void) { copy(-1); }
static inline void LDIR(void) { do copy(1); while (BC); }
static inline void LDDR(void) { do copy(-1); while (BC); }
static inline void look(int by) { bool c = CY; (void)sub(A, U8(HL), 0); CY = c; HL += by; BC--; PV = BC != 0; }
static inline void CPI(void) { look(1); }
static inline void CPD(void) { look(-1); }
static inline void CPIR(void) { do look(1); while (BC && !Z); }
static inline void CPDR(void) { do look(-1); while (BC && !Z); }
static inline void take(int by) { U8(HL) = port_in(BC); HL += by; B--; told(B); N = 1; }
static inline void INI(void) { take(1); }
static inline void IND(void) { take(-1); }
static inline void INIR(void) { do take(1); while (B); }
static inline void INDR(void) { do take(-1); while (B); }
static inline void give(int by) { uint8_t v = U8(HL); B--; port_out(BC, v); HL += by; told(B); N = 1; }
static inline void OUTI(void) { give(1); }
static inline void OUTD(void) { give(-1); }
static inline void OTIR(void) { do give(1); while (B); }
static inline void OTDR(void) { do give(-1); while (B); }
