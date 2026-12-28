// A vector unit of the PlayStation 2 as the C of its programs has it.
#pragma STDC FENV_ACCESS ON

typedef unsigned char u8;
typedef unsigned short u16;
typedef short i16;
typedef unsigned u32;
typedef int i32;
typedef unsigned long long u64;
typedef u32 v4 __attribute__((vector_size(16)));
typedef i32 i4 __attribute__((vector_size(16)));
typedef float f4 __attribute__((vector_size(16)));
typedef v4 unaligned_v4 __attribute__((aligned(4)));

typedef struct {
  v4 f[33];
  u32 vi[16];
  u32 q, i, r, p, mac, clip, status, top, itop, pc;
  // The pairs it may still run, and whether it goes on at `pc` as a start of its own.
  i32 left;
  u32 on;
  u8 *memory;
  void *of;
  void (*send)(void *of, u32 at);
  u32 (*elementary)(u32 code, const u32 *value, u32 lane);
} S;

// How the processor's arithmetic goes: cutting off with denormals as zero, and as others expect it.
#define CUT 0xffc0
#define ROUND 0x1f80
#define RARELY(x) __builtin_expect((x) != 0, 0)

#define ALL(x) ((v4){0} + (u32)(x))
#define LANE(v, n) __builtin_shufflevector(v, v, n, n, n, n)
#define TURN(v, x, y, z) __builtin_shufflevector(v, v, x, y, z, z)
#define LANES(m) ((v4){(m) & 8 ? ~0u : 0, (m) & 4 ? ~0u : 0, (m) & 2 ? ~0u : 0, (m) & 1 ? ~0u : 0})
#define SELECT(old, new, m) (((old) & ~LANES(m)) | ((new) & LANES(m)))
#define AT(n) (((n) & MASK) * 16)
#define LOAD(at) (*(const unaligned_v4 *)(memory + (at)))
#define STORE(at, value, m)                                        \
  do {                                                             \
    unaligned_v4 *to = (unaligned_v4 *)(memory + (at));            \
    v4 stored = (value);                                           \
    *to = (m) == 15 ? stored : SELECT(*to, stored, m);             \
  } while (0)
#define SEND(at)                    \
  do {                              \
    __builtin_ia32_ldmxcsr(ROUND);  \
    s->send(s->of, at);             \
    __builtin_ia32_ldmxcsr(CUT);    \
  } while (0)
#define ELEMENTARY(code, v, lane)                      \
  ({                                                   \
    v4 given = (v);                                    \
    __builtin_ia32_ldmxcsr(ROUND);                     \
    u32 got = s->elementary(code, (u32 *)&given, lane); \
    __builtin_ia32_ldmxcsr(CUT);                       \
    got;                                               \
  })

// What an operation gives, and the lanes that were too large and too small for the range.
typedef struct {
  v4 v, over, under;
} R;

static inline int any(v4 lanes) { return __builtin_ia32_movmskps((f4)lanes); }
static inline int is_zero(u32 value) { return (value & 0x7f800000u) == 0; }

static inline double widen(u32 value) {
  union { u64 bits; double real; } to;
  to.bits = (u64)(value >> 31) << 63;
  if (!is_zero(value)) to.bits |= (u64)((value >> 23 & 0xff) + 896) << 52 | (u64)(value & 0x7fffff) << 29;
  return to.real;
}

static inline u32 narrow(double value, u32 *over, u32 *under) {
  union { double real; u64 bits; } from = {value};
  u32 sign = (u32)(from.bits >> 63) << 31;
  int exponent = (int)(from.bits >> 52 & 0x7ff) - 896;
  *over = *under = 0;
  if ((from.bits << 1) == 0) return sign;
  if (exponent > 255) { *over = ~0u; return sign | 0x7fffffff; }
  if (exponent <= 0) { *under = ~0u; return sign; }
  return sign | (u32)exponent << 23 | (u32)(from.bits >> 29 & 0x7fffff);
}

// The operations in 64 bits, for results at the end of the range.
static __attribute__((noinline)) R exact(v4 a, v4 b, int product) {
  __builtin_ia32_ldmxcsr(ROUND);
  R out;
  for (int n = 0; n < 4; n++) {
    double x = widen(a[n]), y = widen(b[n]);
    u32 over, under;
    int apart = (int)(a[n] >> 23 & 0xff) - (int)(b[n] >> 23 & 0xff);
    double value = product ? x * y : x + y;
    if (!product && !is_zero(a[n]) && !is_zero(b[n])) {
      if (apart > 25) value = x;
      if (apart < -25) value = y;
    }
    out.v[n] = narrow(value, &over, &under);
    out.over[n] = over;
    out.under[n] = under;
  }
  __builtin_ia32_ldmxcsr(CUT);
  return out;
}

static inline v4 at_the_end(v4 value) { return (v4)((i4)(value & 0x7fffffffu) > 0x7f7ffffe); }
static inline v4 zeros(v4 value) { return (v4)((value & 0x7f800000u) == 0); }

static inline R add4(v4 a, v4 b, int lanes) {
  // A number too small to reach the other's last place leaves it as it is.
  i4 apart = (i4)(a & 0x7f800000u) - (i4)(b & 0x7f800000u);
  v4 x = a & ~((v4)(apart < -(25 << 23)) & 0x7fffffffu);
  v4 y = b & ~((v4)(apart > (25 << 23)) & 0x7fffffffu);
  R out = {(v4)((f4)x + (f4)y), {0}, {0}};
  if (RARELY(any(at_the_end(out.v) & LANES(lanes)))) return exact(a, b, 0);
  // Two that take each other away leave nothing, which is not too small.
  v4 none = (v4)(x == (y ^ 0x80000000u)) | (zeros(x) & zeros(y));
  out.under = zeros(out.v) & ~none;
  return out;
}

static inline R sub4(v4 a, v4 b, int lanes) { return add4(a, b ^ 0x80000000u, lanes); }

static inline R mul4(v4 a, v4 b, int lanes) {
  R out = {(v4)((f4)a * (f4)b), {0}, {0}};
  if (RARELY(any(at_the_end(out.v) & LANES(lanes)))) return exact(a, b, 1);
  out.under = zeros(out.v) & ~(zeros(a) | zeros(b));
  return out;
}

// The bits as integers that order as the numbers do, denormals among them.
static inline i4 pattern(v4 v) { return (i4)(v ^ ((v4)((i4)v >> 31) & 0x7fffffffu)); }
static inline v4 max4(v4 a, v4 b) {
  v4 first = (v4)(pattern(a) >= pattern(b));
  return (a & first) | (b & ~first);
}
static inline v4 min4(v4 a, v4 b) {
  v4 first = (v4)(pattern(a) <= pattern(b));
  return (a & first) | (b & ~first);
}

static inline v4 from_int(v4 v, int one) {
  return (v4)(__builtin_convertvector((i4)v, f4) * ((f4){0} + 1.0f / (float)one));
}

static inline v4 to_int(v4 v, int one) {
  v4 number = v & ~zeros(v);
  v4 out = (v4)__builtin_ia32_cvttps2dq((f4)number * ((f4){0} + (float)one));
  // One too large is the largest there is; the processor gives the smallest for both.
  v4 large = (v4)(out == 0x80000000u) & ~(v4)((i4)v >> 31);
  return out ^ large;
}

// The flags of the lanes, the first in the highest bit.
static inline u32 turned(v4 lanes) { return (u32)any(__builtin_shufflevector(lanes, lanes, 3, 2, 1, 0)); }
static inline u32 mac_of(R r, int lanes) {
  v4 of = LANES(lanes);
  return turned(zeros(r.v) & of) | turned(r.v & of) << 4 | turned(r.under & of) << 8 | turned(r.over & of) << 12;
}
static inline u32 status_of(u32 status, u32 mac) {
  u32 now = ((mac & 15) != 0) | ((mac >> 4 & 15) != 0) << 1 | ((mac >> 8 & 15) != 0) << 2 | ((mac >> 12 & 15) != 0) << 3;
  return (status & ~15u) | now | now << 6;
}

static inline i4 ordered(v4 v) {
  i4 size = (i4)(v & 0x7fffffffu & ~zeros(v)), sign = (i4)v >> 31;
  return (size ^ sign) - sign;
}
static inline u32 clip_of(v4 a, v4 w) {
  i4 value = ordered(a), limit = ordered(w & 0x7fffffffu);
  u32 above = (u32)any((v4)(value > limit)), below = (u32)any((v4)(value < -limit));
  return (above & 1) | (below & 1) << 1 | (above & 2) << 1 | (below & 2) << 2 | (above & 4) << 2 | (below & 4) << 3;
}

static __attribute__((noinline)) u32 exact_division(u32 a, u32 b, int by_root) {
  __builtin_ia32_ldmxcsr(ROUND);
  double y = widen(b);
  u32 over, under;
  if (by_root) y = __builtin_sqrt(__builtin_fabs(y));
  u32 out = narrow(widen(a) / y, &over, &under);
  __builtin_ia32_ldmxcsr(CUT);
  return out;
}
static inline u32 divide(u32 a, u32 b) {
  if (is_zero(b)) return ((a ^ b) & 0x80000000u) | 0x7fffffffu;
  union { u32 bits; float real; } x = {a}, y = {b}, out;
  out.real = x.real / y.real;
  if (RARELY((a & 0x7f800000) == 0x7f800000 || (b & 0x7f800000) == 0x7f800000 || (out.bits & 0x7fffffff) > 0x7f7ffffe))
    return exact_division(a, b, 0);
  return out.bits;
}
static inline u32 divide_by_root(u32 a, u32 b) {
  if (is_zero(b)) return ((a ^ b) & 0x80000000u) | 0x7fffffffu;
  return exact_division(a, b, 1);
}
static __attribute__((noinline)) u32 root(u32 value) {
  __builtin_ia32_ldmxcsr(ROUND);
  u32 over, under;
  u32 out = narrow(__builtin_sqrt(__builtin_fabs(widen(value))), &over, &under);
  __builtin_ia32_ldmxcsr(CUT);
  return out;
}
static inline u32 division_of(u32 n, u32 d) {
  return is_zero(d) ? (is_zero(n) ? 1u << 4 : 1u << 5) : 0;
}
static inline u32 root_of(u32 value) { return value >> 31 && !is_zero(value) ? 1u << 4 : 0; }
static inline u32 divided(u32 status, u32 now) { return (status & ~0x30u) | now | now << 6; }

