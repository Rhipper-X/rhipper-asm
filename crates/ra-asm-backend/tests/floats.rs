//! Floating point: on the SH-4 the fixtures run, with singles and doubles in the unit's
//! registers; on the SH-2 the same IR becomes calls of the runtime's helpers, which the crate
//! names and does not supply, so there the test reads the assembly.

#![allow(clippy::float_cmp, clippy::cast_precision_loss, reason = "the expected values are Rust's own arithmetic on the same numbers")]

mod support;

use ra_asm_backend::{RUNTIME_FP, SuperH};
use support::{assembly, check_on, check_wide_on};

const SINGLES: &str = "
declare float @llvm.fabs.f32(float)
declare float @llvm.fmuladd.f32(float, float, float)

define i32 @fmath(i32 %abits, i32 %bbits) {
entry:
  %a = bitcast i32 %abits to float
  %b = bitcast i32 %bbits to float
  %s = fadd float %a, %b
  %d = fsub float %a, %b
  %p = fmul float %s, %d
  %q = fdiv float %p, 3.000000e+00
  %n = fneg float %q
  %ab = call float @llvm.fabs.f32(float %d)
  %t = fadd float %n, %ab
  %c = fmul float %t, 0x3FB99999A0000000
  %m = call float @llvm.fmuladd.f32(float %c, float %a, float 1.000000e+00)
  %z = fadd float %m, 0.000000e+00
  %r = bitcast float %z to i32
  ret i32 %r
}

define i32 @fcompare(i32 %abits, i32 %bbits) {
entry:
  %a = bitcast i32 %abits to float
  %b = bitcast i32 %bbits to float
  %c0 = fcmp oeq float %a, %b
  %c1 = fcmp ogt float %a, %b
  %c2 = fcmp oge float %a, %b
  %c3 = fcmp olt float %a, %b
  %c4 = fcmp ole float %a, %b
  %c5 = fcmp one float %a, %b
  %c6 = fcmp ord float %a, %b
  %c7 = fcmp ueq float %a, %b
  %c8 = fcmp ugt float %a, %b
  %c9 = fcmp uge float %a, %b
  %c10 = fcmp ult float %a, %b
  %c11 = fcmp ule float %a, %b
  %c12 = fcmp une float %a, %b
  %c13 = fcmp uno float %a, %b
  %z0 = zext i1 %c0 to i32
  %z1 = zext i1 %c1 to i32
  %z2 = zext i1 %c2 to i32
  %z3 = zext i1 %c3 to i32
  %z4 = zext i1 %c4 to i32
  %z5 = zext i1 %c5 to i32
  %z6 = zext i1 %c6 to i32
  %z7 = zext i1 %c7 to i32
  %z8 = zext i1 %c8 to i32
  %z9 = zext i1 %c9 to i32
  %z10 = zext i1 %c10 to i32
  %z11 = zext i1 %c11 to i32
  %z12 = zext i1 %c12 to i32
  %z13 = zext i1 %c13 to i32
  %s1 = shl i32 %z1, 1
  %s2 = shl i32 %z2, 2
  %s3 = shl i32 %z3, 3
  %s4 = shl i32 %z4, 4
  %s5 = shl i32 %z5, 5
  %s6 = shl i32 %z6, 6
  %s7 = shl i32 %z7, 7
  %s8 = shl i32 %z8, 8
  %s9 = shl i32 %z9, 9
  %s10 = shl i32 %z10, 10
  %s11 = shl i32 %z11, 11
  %s12 = shl i32 %z12, 12
  %s13 = shl i32 %z13, 13
  %o1 = or i32 %z0, %s1
  %o2 = or i32 %o1, %s2
  %o3 = or i32 %o2, %s3
  %o4 = or i32 %o3, %s4
  %o5 = or i32 %o4, %s5
  %o6 = or i32 %o5, %s6
  %o7 = or i32 %o6, %s7
  %o8 = or i32 %o7, %s8
  %o9 = or i32 %o8, %s9
  %o10 = or i32 %o9, %s10
  %o11 = or i32 %o10, %s11
  %o12 = or i32 %o11, %s12
  %o13 = or i32 %o12, %s13
  %big = select i1 %c1, float %a, float %b
  br i1 %c3, label %less, label %done
less:
  br label %done
done:
  %tag = phi i32 [ 65536, %less ], [ 0, %entry ]
  %bb = bitcast float %big to i32
  %top = and i32 %bb, -131072
  %r1 = or i32 %o13, %tag
  %r = xor i32 %r1, %top
  ret i32 %r
}

define i32 @convert(i32 %x) {
entry:
  %f = sitofp i32 %x to float
  %u = uitofp i32 %x to float
  %d = sitofp i32 %x to double
  %ud = uitofp i32 %x to double
  %half = fmul float %f, 5.000000e-01
  %i = fptosi float %half to i32
  %uh = fmul float %u, 5.000000e-01
  %ui = fptoui float %uh to i32
  %quarter = fmul double %ud, 7.500000e-01
  %di = fptoui double %quarter to i32
  %ds = fptosi double %d to i32
  %e = fpext float %half to double
  %sum = fadd double %e, %d
  %tr = fptrunc double %sum to float
  %trb = bitcast float %tr to i32
  %b = trunc i32 %x to i8
  %bf = sitofp i8 %b to float
  %bu = uitofp i8 %b to float
  %bs = fadd float %bf, %bu
  %bi = fptosi float %bs to i16
  %bz = zext i16 %bi to i32
  %t1 = xor i32 %i, %ui
  %t2 = add i32 %t1, %di
  %t3 = xor i32 %t2, %trb
  %t4 = add i32 %t3, %ds
  %t5 = add i32 %t4, %bz
  ret i32 %t5
}

define i32 @harmonic(i32 %n) {
entry:
  br label %loop
loop:
  %i = phi i32 [ 1, %entry ], [ %i1, %loop ]
  %sum = phi float [ 0.000000e+00, %entry ], [ %sum1, %loop ]
  %prev = phi float [ 1.000000e+00, %entry ], [ %term, %loop ]
  %fi = sitofp i32 %i to float
  %term = fdiv float %prev, %fi
  %sum1 = fadd float %sum, %term
  %i1 = add i32 %i, 1
  %more = icmp sle i32 %i1, %n
  br i1 %more, label %loop, label %out
out:
  %r = bitcast float %sum1 to i32
  ret i32 %r
}
";

fn f(bits: u32) -> f32 {
    f32::from_bits(bits)
}

#[test]
fn singles() {
    let fmath = |a: u32, b: u32| {
        let (a, b) = (f(a), f(b));
        let t = -(((a + b) * (a - b)) / 3.0) + (a - b).abs();
        let c = t * 0.1f32;
        (c * a + 1.0 + 0.0).to_bits()
    };
    let bits = |x: f32| x.to_bits();
    let pairs = [
        (bits(1.5), bits(2.25)),
        (bits(-7.0), bits(0.125)),
        (bits(1e10), bits(3.0)),
        (bits(0.0), bits(0.0)),
        (bits(123.456), bits(-654.321)),
    ];
    let expected: Vec<([u32; 2], u32)> = pairs.iter().map(|&(a, b)| ([a, b], fmath(a, b))).collect();
    let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check_on(SuperH::Sh4, &[SINGLES], "fmath", &cases);

    let fcompare = |a: u32, b: u32| {
        let (x, y) = (f(a), f(b));
        let unordered = x.is_nan() || y.is_nan();
        let flags = [
            x == y,
            x > y,
            x >= y,
            x < y,
            x <= y,
            !unordered && x != y,
            !unordered,
            unordered || x == y,
            unordered || x > y,
            unordered || x >= y,
            unordered || x < y,
            unordered || x <= y,
            x != y,
            unordered,
        ];
        let set = flags.iter().enumerate().fold(0u32, |set, (n, &flag)| set | u32::from(flag) << n);
        let big = if x > y { a } else { b };
        (set | if x < y { 65536 } else { 0 }) ^ (big & 0xfffe_0000)
    };
    let nan = f32::NAN.to_bits();
    let pairs = [
        (bits(1.0), bits(2.0)),
        (bits(2.0), bits(1.0)),
        (bits(3.5), bits(3.5)),
        (nan, bits(1.0)),
        (bits(-1.0), nan),
        (bits(-0.0), bits(0.0)),
        (bits(-5.0), bits(-6.0)),
    ];
    let expected: Vec<([u32; 2], u32)> = pairs.iter().map(|&(a, b)| ([a, b], fcompare(a, b))).collect();
    let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check_on(SuperH::Sh4, &[SINGLES], "fcompare", &cases);

    let convert = |x: u32| {
        let s = x as i32;
        let half = s as f32 * 0.5;
        let i = half as i32 as u32;
        let ui = (x as f32 * 0.5) as u32;
        let di = (f64::from(x) * 0.75) as u32;
        let ds = f64::from(s) as i32 as u32;
        let trb = ((f64::from(half) + f64::from(s)) as f32).to_bits();
        let b = x as u8;
        let bz = u32::from((f32::from(b as i8) + f32::from(b)) as i16 as u16);
        ((i ^ ui).wrapping_add(di) ^ trb).wrapping_add(ds).wrapping_add(bz)
    };
    let inputs = [0u32, 1, 7, 1000, 0xffff_ffff, 0x8000_0000, 0x7fff_ffff, 0xc000_0000, 0x1234_5678, 0xffff_ff80];
    let expected: Vec<([u32; 1], u32)> = inputs.iter().map(|&x| ([x], convert(x))).collect();
    let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check_on(SuperH::Sh4, &[SINGLES], "convert", &cases);

    let harmonic = |n: i32| {
        let (mut sum, mut prev) = (0f32, 1f32);
        for i in 1..=n.max(1) {
            prev /= i as f32;
            sum += prev;
        }
        sum.to_bits()
    };
    check_on(SuperH::Sh4, &[SINGLES], "harmonic", &[(&[1], harmonic(1)), (&[5], harmonic(5)), (&[30], harmonic(30))]);
}

const DOUBLES: &str = "
declare double @llvm.fabs.f64(double)

define double @join(i32 %lo, i32 %hi) {
entry:
  %l = zext i32 %lo to i64
  %h = zext i32 %hi to i64
  %s = shl i64 %h, 32
  %bits = or i64 %s, %l
  %d = bitcast i64 %bits to double
  ret double %d
}

define i64 @dmath(i32 %alo, i32 %ahi, i32 %blo, i32 %bhi) {
entry:
  %a = call double @join(i32 %alo, i32 %ahi)
  %b = call double @join(i32 %blo, i32 %bhi)
  %s = fadd double %a, %b
  %d = fsub double %a, %b
  %p = fmul double %s, %d
  %q = fdiv double %p, 7.000000e+00
  %n = fneg double %q
  %ab = call double @llvm.fabs.f64(double %d)
  %t = fadd double %n, %ab
  %less = fcmp olt double %a, %b
  %same = fcmp oeq double %s, %d
  %pick = select i1 %less, double %t, double %p
  %scaled = fmul double %pick, 0x3FB999999999999A
  %out = select i1 %same, double 1.000000e+100, double %scaled
  %r = bitcast double %out to i64
  ret i64 %r
}

@cells = global [3 x double] [double 1.500000e+00, double -2.250000e+00, double 1.000000e+03], align 8

define i64 @dmemory(i32 %k) {
entry:
  %slot = alloca double, align 8
  %p = getelementptr inbounds [3 x double], ptr @cells, i32 0, i32 %k
  %x = load double, ptr %p, align 8
  %y = load double, ptr getelementptr inbounds ([3 x double], ptr @cells, i32 0, i32 2), align 8
  %sum = fadd double %x, %y
  store double %sum, ptr %slot, align 8
  store double %sum, ptr @cells, align 8
  %back = load double, ptr %slot, align 8
  %first = load double, ptr @cells, align 8
  %r = fmul double %back, %first
  %bits = bitcast double %r to i64
  ret i64 %bits
}
";

fn halves(bits: u64) -> [u32; 2] {
    [bits as u32, (bits >> 32) as u32]
}

#[test]
fn doubles() {
    let dmath = |a: f64, b: f64| {
        let (s, diff) = (a + b, a - b);
        let p = s * diff;
        let t = -(p / 7.0) + diff.abs();
        let out = if s == diff { 1e100 } else { (if a < b { t } else { p }) * 0.1 };
        out.to_bits()
    };
    let pairs = [(1.5f64, 2.25f64), (-7.0, 0.125), (1e200, 3.0), (5.0, 0.0), (123.456, -654.321), (2.0, 1.0)];
    let expected: Vec<([u32; 4], u64)> = pairs
        .iter()
        .map(|&(a, b)| {
            let (x, y) = (halves(a.to_bits()), halves(b.to_bits()));
            ([x[0], x[1], y[0], y[1]], dmath(a, b))
        })
        .collect();
    let cases: Vec<(&[u32], u64)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check_wide_on(SuperH::Sh4, &[DOUBLES], "dmath", &cases);
    // Each call is a program of its own, so the cells are as the module has them.
    let dmemory = |k: usize| {
        let sum: f64 = [1.5, -2.25, 1000.0][k] + 1000.0;
        (sum * sum).to_bits()
    };
    check_wide_on(SuperH::Sh4, &[DOUBLES], "dmemory", &[(&[1], dmemory(1))]);
    check_wide_on(SuperH::Sh4, &[DOUBLES], "dmemory", &[(&[2], dmemory(2))]);
}

const CALLS: &str = "
define float @mix(float %a, double %b, float %c, i32 %k, double %d, float %e) {
entry:
  %bf = fptrunc double %b to float
  %df = fptrunc double %d to float
  %kf = sitofp i32 %k to float
  %t1 = fmul float %a, 2.000000e+00
  %t2 = fmul float %bf, 3.000000e+00
  %t3 = fmul float %c, 5.000000e+00
  %t4 = fmul float %df, 7.000000e+00
  %t5 = fmul float %e, 1.100000e+01
  %s1 = fadd float %t1, %t2
  %s2 = fadd float %s1, %t3
  %s3 = fadd float %s2, %t4
  %s4 = fadd float %s3, %t5
  %s5 = fadd float %s4, %kf
  ret float %s5
}

define float @ten(float %a, float %b, float %c, float %d, float %e, float %f, float %g, float %h, float %i, float %j) {
entry:
  %t1 = fsub float %a, %b
  %t2 = fmul float %t1, %c
  %t3 = fadd float %t2, %d
  %t4 = fsub float %t3, %e
  %t5 = fmul float %t4, %f
  %t6 = fadd float %t5, %g
  %t7 = fsub float %t6, %h
  %t8 = fmul float %t7, %i
  %t9 = fadd float %t8, %j
  ret float %t9
}

define double @five(double %a, double %b, double %c, double %d, double %e, i32 %k, i64 %w) {
entry:
  %t1 = fsub double %a, %b
  %t2 = fmul double %t1, %c
  %t3 = fadd double %t2, %d
  %t4 = fmul double %t3, %e
  %kf = sitofp i32 %k to double
  %t5 = fadd double %t4, %kf
  %wl = trunc i64 %w to i32
  %wf = sitofp i32 %wl to double
  %t6 = fadd double %t5, %wf
  ret double %t6
}

define i32 @fcalls(i32 %x) {
entry:
  %f = sitofp i32 %x to float
  %g = fmul float %f, 2.500000e-01
  %wide = fpext float %g to double
  %m1 = call float @mix(float %f, double 1.500000e+00, float %g, i32 %x, double %wide, float 2.000000e+00)
  %m2 = call float @ten(float 1.000000e+00, float 2.000000e+00, float %f, float 4.000000e+00, float %g, float 6.000000e+00, float %m1, float 8.000000e+00, float 9.000000e+00, float %f)
  %w = sext i32 %x to i64
  %m3 = call double @five(double %wide, double 2.000000e+00, double 3.000000e+00, double 4.000000e+00, double %wide, i32 %x, i64 %w)
  %m3f = fptrunc double %m3 to float
  %s1 = fadd float %m1, %m2
  %s2 = fadd float %s1, %m3f
  %s3 = fadd float %s2, %f
  %s4 = fadd float %s3, %g
  %r = bitcast float %s4 to i32
  ret i32 %r
}
";

#[test]
fn calls_with_singles_and_doubles() {
    // More singles than the eight registers, a fifth double on the stack, and singles that
    // live across the calls.
    let fcalls = |x: i32| {
        let f = x as f32;
        let g = f * 0.25;
        let wide = f64::from(g);
        let m1 = f * 2.0 + 1.5f32 * 3.0 + g * 5.0 + (wide as f32) * 7.0 + 2.0f32 * 11.0 + x as f32;
        let m2 = ((((1.0f32 - 2.0) * f + 4.0 - g) * 6.0 + m1 - 8.0) * 9.0) + f;
        let m3 = ((wide - 2.0) * 3.0 + 4.0) * wide + f64::from(x) + f64::from(x);
        (m1 + m2 + m3 as f32 + f + g).to_bits()
    };
    check_on(
        SuperH::Sh4,
        &[CALLS],
        "fcalls",
        &[(&[0], fcalls(0)), (&[3], fcalls(3)), (&[0xffff_ff00], fcalls(-256)), (&[100_000], fcalls(100_000))],
    );
}

const WIDE: &str = "
define i64 @double_of_signed(i32 %lo, i32 %hi) {
entry:
  %l = zext i32 %lo to i64
  %h = zext i32 %hi to i64
  %s = shl i64 %h, 32
  %x = or i64 %s, %l
  %d = sitofp i64 %x to double
  %bits = bitcast double %d to i64
  ret i64 %bits
}

define i64 @double_of_unsigned(i32 %lo, i32 %hi) {
entry:
  %l = zext i32 %lo to i64
  %h = zext i32 %hi to i64
  %s = shl i64 %h, 32
  %x = or i64 %s, %l
  %d = uitofp i64 %x to double
  %bits = bitcast double %d to i64
  ret i64 %bits
}

define i32 @single_of_wide(i32 %lo, i32 %hi) {
entry:
  %l = zext i32 %lo to i64
  %h = zext i32 %hi to i64
  %s = shl i64 %h, 32
  %x = or i64 %s, %l
  %u = uitofp i64 %x to float
  %i = sitofp i64 %x to float
  %ub = bitcast float %u to i32
  %ib = bitcast float %i to i32
  %rot = shl i32 %ib, 1
  %r = xor i32 %ub, %rot
  ret i32 %r
}

define i64 @wide_of_double(i32 %lo, i32 %hi) {
entry:
  %l = zext i32 %lo to i64
  %h = zext i32 %hi to i64
  %s = shl i64 %h, 32
  %bits = or i64 %s, %l
  %d = bitcast i64 %bits to double
  %signed = fptosi double %d to i64
  %mag = call double @llvm.fabs.f64(double %d)
  %unsigned = fptoui double %mag to i64
  %f = fptrunc double %d to float
  %from_single = fptosi float %f to i64
  %t = xor i64 %signed, %unsigned
  %r = add i64 %t, %from_single
  ret i64 %r
}
declare double @llvm.fabs.f64(double)
";

#[test]
fn sixty_four_bit_integers_to_and_from_floating_point() {
    let modules = [WIDE, RUNTIME_FP];
    let values: [u64; 8] =
        [0, 1, 0xffff_ffff, 0x1_0000_0000, 0x8000_0000_0000_0000, 0xffff_ffff_ffff_ffff, 0x0123_4567_89ab_cdef, 0x7fff_ffff_ffff_fc00];
    let args: Vec<[u32; 2]> = values.iter().map(|&x| halves(x)).collect();
    let signed: Vec<(&[u32], u64)> = args.iter().zip(values).map(|(args, x)| (&args[..], (x as i64 as f64).to_bits())).collect();
    check_wide_on(SuperH::Sh4, &modules, "double_of_signed", &signed);
    let unsigned: Vec<(&[u32], u64)> = args.iter().zip(values).map(|(args, x)| (&args[..], (x as f64).to_bits())).collect();
    check_wide_on(SuperH::Sh4, &modules, "double_of_unsigned", &unsigned);
    let single: Vec<(&[u32], u32)> =
        args.iter().zip(values).map(|(args, x)| (&args[..], (x as f32).to_bits() ^ ((x as i64 as f32).to_bits() << 1))).collect();
    check_on(SuperH::Sh4, &modules, "single_of_wide", &single);
    // A value with more bits than a double holds, whose low bits decide which way a single rounds.
    let tie = 0x0000_0100_0000_8001u64;
    check_on(SuperH::Sh4, &modules, "single_of_wide", &[(&halves(tie), (tie as f32).to_bits() ^ ((tie as i64 as f32).to_bits() << 1))]);
    let doubles = [0.0f64, 1.0, -1.0, 4_294_967_296.0, -4_294_967_297.5, 1e15, -9.007e15, 123_456_789_012.75, 9.0e18];
    let dargs: Vec<[u32; 2]> = doubles.iter().map(|x| halves(x.to_bits())).collect();
    let back: Vec<(&[u32], u64)> = dargs
        .iter()
        .zip(doubles)
        .map(|(args, x)| (&args[..], ((x as i64 as u64) ^ (x.abs() as u64)).wrapping_add(f64::from(x as f32) as i64 as u64)))
        .collect();
    check_wide_on(SuperH::Sh4, &modules, "wide_of_double", &back);
}

#[test]
fn the_sh2_calls_the_runtime_for_floating_point() {
    let sh2 = assembly(SuperH::Sh2, &[SINGLES, DOUBLES, CALLS, WIDE]);
    for helper in [
        "__ra_f32_add",
        "__ra_f32_sub",
        "__ra_f32_mul",
        "__ra_f32_div",
        "__ra_f32_eq",
        "__ra_f32_gt",
        "__ra_i32_to_f32",
        "__ra_u32_to_f32",
        "__ra_f32_to_i32",
        "__ra_f32_to_u32",
        "__ra_f32_to_f64",
        "__ra_f64_to_f32",
        "__ra_f64_add",
        "__ra_f64_div",
        "__ra_f64_gt",
        "__ra_i32_to_f64",
        "__ra_u32_to_f64",
        "__ra_f64_to_u32",
        "__ra_i64_to_f64",
        "__ra_u64_to_f32",
        "__ra_f64_to_i64",
        "__ra_f64_to_u64",
        "__ra_f32_to_i64",
    ] {
        assert!(sh2.contains(&format!("\t.long\t{helper}\n")), "no call of {helper}");
    }
    for line in sh2.lines().filter(|line| line.starts_with('\t')) {
        let name = line.trim().split('\t').next().unwrap_or("");
        assert!(
            !(name.starts_with('f') || name == "lds" && line.contains("fp")),
            "an instruction of the floating-point unit on the SH-2: {line}"
        );
    }
    let sh4 = assembly(SuperH::Sh4, &[SINGLES, DOUBLES, CALLS]);
    assert!(!sh4.contains("__ra_"), "the SH-4 computes with its own unit");
}
