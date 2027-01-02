//! The 64-bit PowerPC: small modules compiled, and run on the repository's interpreter or read
//! back as a listing.

#[path = "support/loops.rs"]
mod loops;
#[path = "support/ppc64.rs"]
mod support;

use std::fmt::Write;

use loops::LOOPS;
use support::{assembly, call, check, check_in, listing, refusal};

const HEAD: &str = "target datalayout = \"E-m:e-Fi64-i64:64-n32:64-S128\"\n";

fn module(body: &str) -> String {
    format!("{HEAD}{body}")
}

#[test]
fn arithmetic_of_a_register() {
    let m = module(
        "define i64 @f(i64 %a, i64 %b) {
  %s = add i64 %a, %b
  %d = sub i64 %s, 7
  %m = mul i64 %d, %b
  %x = xor i64 %m, -6148914691236517206
  %o = or i64 %x, 4294967296
  %n = and i64 %o, -256
  ret i64 %n
}
",
    );
    let f = |a: u64, b: u64| ((a.wrapping_add(b).wrapping_sub(7).wrapping_mul(b) ^ 0xaaaa_aaaa_aaaa_aaaa) | 0x1_0000_0000) & !0xff;
    check(&m, "f", &[(&[1, 2], f(1, 2)), (&[u64::MAX, 0x1234_5678_9abc_def0], f(u64::MAX, 0x1234_5678_9abc_def0)), (&[0, 0], f(0, 0))]);
}

#[test]
fn narrow_integers_are_widened_where_they_are_read() {
    let m = module(
        "define i64 @f(i32 %a, i32 %b) {
  %s = add i32 %a, %b
  %h = lshr i32 %s, 4
  %z = zext i32 %h to i64
  ret i64 %z
}
define i64 @g(i8 %a, i16 %b) {
  %x = sext i8 %a to i64
  %y = zext i16 %b to i64
  %m = mul i64 %x, %y
  ret i64 %m
}
define signext i32 @h(i32 signext %a, i32 signext %b) {
  %d = sdiv i32 %a, %b
  %r = srem i32 %a, %b
  %s = ashr i32 %d, 1
  %t = add i32 %s, %r
  ret i32 %t
}
define zeroext i16 @k(i64 %a) {
  %t = trunc i64 %a to i16
  %u = add i16 %t, 1
  ret i16 %u
}
",
    );
    check(&m, "f", &[(&[0xffff_ffff, 1], 0), (&[0xdead_beef_8000_0000, 0x1_7000_0000], 0x0f00_0000)]);
    check(&m, "g", &[(&[0x1ff, 0x1_0003], (-3i64) as u64), (&[0x7f, 0xffff], 127 * 65535)]);
    check(&m, "h", &[(&[(-7i64) as u64, 2], (-3i64) as u64), (&[100, 7], 9)]);
    check(&m, "k", &[(&[0x1_ffff], 0), (&[0xabcd_0041], 0x42)]);
}

#[test]
fn shifts_and_division() {
    let m = module(
        "define i64 @f(i64 %a, i64 %n) {
  %l = shl i64 %a, %n
  %r = lshr i64 %a, %n
  %s = ashr i64 %a, 3
  %x = xor i64 %l, %r
  %y = add i64 %x, %s
  ret i64 %y
}
define i64 @d(i64 %a, i64 %b) {
  %q = udiv i64 %a, %b
  %r = urem i64 %a, %b
  %s = sdiv i64 %a, %b
  %t = srem i64 %a, %b
  %x = add i64 %q, %r
  %y = mul i64 %s, 1000
  %z = add i64 %y, %t
  %w = xor i64 %x, %z
  ret i64 %w
}
",
    );
    let f = |a: u64, n: u32| ((a << n) ^ (a >> n)).wrapping_add(((a as i64) >> 3) as u64);
    check(&m, "f", &[(&[0x8000_0000_0000_00f1, 4], f(0x8000_0000_0000_00f1, 4)), (&[0x1234, 63], f(0x1234, 63))]);
    let d = |a: u64, b: u64| {
        let (s, t) = ((a as i64).wrapping_div(b as i64), (a as i64).wrapping_rem(b as i64));
        (a / b).wrapping_add(a % b) ^ (s.wrapping_mul(1000).wrapping_add(t) as u64)
    };
    check(&m, "d", &[(&[100, 7], d(100, 7)), (&[(-100i64) as u64, 7], d((-100i64) as u64, 7)), (&[u64::MAX, 3], d(u64::MAX, 3))]);
}

#[test]
fn compares_branches_and_a_switch() {
    let m = module(
        "define i64 @f(i64 %a, i64 %b) {
entry:
  %lt = icmp slt i64 %a, %b
  br i1 %lt, label %less, label %more
less:
  %u = icmp ult i64 %a, %b
  %z = zext i1 %u to i64
  ret i64 %z
more:
  %e = icmp eq i64 %a, 70000
  %s = select i1 %e, i64 11, i64 22
  ret i64 %s
}
define i64 @s(i64 %a) {
entry:
  switch i64 %a, label %other [
    i64 1, label %one
    i64 4096, label %big
    i64 -5, label %neg
    i64 81985529216486895, label %wide
  ]
one:
  ret i64 10
big:
  ret i64 20
neg:
  ret i64 30
wide:
  ret i64 40
other:
  ret i64 50
}
define i64 @w(i32 %a, i32 %b) {
  %c = icmp ugt i32 %a, %b
  %d = icmp sgt i32 %a, %b
  %x = zext i1 %c to i64
  %y = zext i1 %d to i64
  %z = shl i64 %y, 1
  %r = or i64 %x, %z
  ret i64 %r
}
define i64 @count(i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %j, %loop ]
  %t = phi i64 [ 0, %entry ], [ %u, %loop ]
  %u = add i64 %t, %i
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, %n
  br i1 %more, label %loop, label %done
done:
  ret i64 %u
}
",
    );
    check(&m, "f", &[(&[1, 2], 1), (&[(-1i64) as u64, 2], 0), (&[70000, 5], 11), (&[9, 5], 22)]);
    check(&m, "s", &[(&[1], 10), (&[4096], 20), (&[(-5i64) as u64], 30), (&[0x0123_4567_89ab_cdef], 40), (&[2], 50)]);
    check(&m, "w", &[(&[0xffff_ffff, 1], 1), (&[1, 0xffff_ffff], 2), (&[0x1_0000_0005, 3], 3), (&[3, 3], 0)]);
    check(&m, "count", &[(&[10], 45), (&[1], 0)]);
}

#[test]
fn memory_of_every_width() {
    let m = module(
        "@g = global i64 81985529216486895, align 8
@bytes = constant [8 x i8] c\"\\01\\02\\03\\04\\05\\06\\07\\08\", align 1
@where = global ptr getelementptr inbounds ([8 x i8], ptr @bytes, i64 0, i64 2), align 8

define i64 @f(i64 %a) {
  %slot = alloca [4 x i64], align 16
  %p = getelementptr inbounds [4 x i64], ptr %slot, i64 0, i64 2
  store i64 %a, ptr %p, align 8
  %b = load i8, ptr %p, align 1
  %q = getelementptr inbounds i8, ptr %p, i64 2
  %h = load i16, ptr %q, align 2
  %r = getelementptr inbounds i8, ptr %p, i64 3
  %w = load i32, ptr %r, align 1
  %bz = zext i8 %b to i64
  %hz = sext i16 %h to i64
  %wz = zext i32 %w to i64
  %x = add i64 %bz, %hz
  %y = xor i64 %x, %wz
  ret i64 %y
}
define i64 @global(i64 %a) {
  %old = load i64, ptr @g, align 8
  store i64 %a, ptr @g, align 8
  %p = load ptr, ptr @where, align 8
  %b = load i8, ptr %p, align 1
  %z = zext i8 %b to i64
  %r = add i64 %old, %z
  ret i64 %r
}
define i64 @odd(ptr %unused, i64 %a) {
  %slot = alloca [24 x i8], align 1
  %p = getelementptr inbounds i8, ptr %slot, i64 5
  store i64 %a, ptr %p, align 1
  %q = getelementptr inbounds i8, ptr %slot, i64 9
  %v = load i32, ptr %q, align 1
  %z = zext i32 %v to i64
  ret i64 %z
}
",
    );
    let a = 0x1181_2233_8455_6677u64;
    let f = 0x11u64.wrapping_add(0x2233) ^ 0x3384_5566;
    check(&m, "f", &[(&[a], f)]);
    check(&m, "global", &[(&[5], 0x0123_4567_89ab_cdef + 3), (&[6], 5 + 3)]);
    check(&m, "odd", &[(&[0, a], 0x8455_6677)]);
}

#[test]
fn calls_direct_through_a_descriptor_and_with_arguments_in_memory() {
    let m = module(
        "define i64 @ten(i64 %a, i64 %b, i64 %c, i64 %d, i64 %e, i64 %f, i64 %g, i64 %h, i64 %i, i32 signext %j) {
  %x = mul i64 %i, 100
  %k = sext i32 %j to i64
  %y = add i64 %x, %k
  %z = add i64 %y, %a
  %w = add i64 %z, %h
  ret i64 %w
}
define i64 @direct(i64 %a) {
  %r = call i64 @ten(i64 %a, i64 2, i64 3, i64 4, i64 5, i64 6, i64 7, i64 8, i64 9, i32 signext -10)
  %s = add i64 %r, %a
  ret i64 %s
}
define i64 @twice(ptr %f, i64 %a) {
  %x = call i64 %f(i64 %a)
  %y = call i64 %f(i64 %x)
  %z = add i64 %y, %a
  ret i64 %z
}
define i64 @through(i64 %a) {
  %r = call i64 @twice(ptr @direct, i64 %a)
  ret i64 %r
}
define i64 @fact(i64 %n) {
entry:
  %base = icmp ult i64 %n, 2
  br i1 %base, label %one, label %more
one:
  ret i64 1
more:
  %m = sub i64 %n, 1
  %r = call i64 @fact(i64 %m)
  %p = mul i64 %r, %n
  ret i64 %p
}
",
    );
    let direct = |a: u64| 900 - 10 + a + 8 + a;
    check(&m, "ten", &[(&[1, 0, 0, 0, 0, 0, 0, 8, 9, (-10i64) as u64], 900 - 10 + 1 + 8)]);
    check(&m, "direct", &[(&[1], direct(1)), (&[1000], direct(1000))]);
    check(&m, "through", &[(&[3], direct(direct(3)) + 3)]);
    check(&m, "fact", &[(&[10], 3_628_800), (&[0], 1)]);
}

#[test]
fn floating_point() {
    let m = module(
        "define i64 @f(i64 %a, i64 %b) {
  %x = bitcast i64 %a to double
  %y = bitcast i64 %b to double
  %s = fadd double %x, %y
  %p = fmul double %s, %y
  %d = fdiv double %p, %x
  %m = fsub double %d, 1.5
  %n = fneg double %m
  %r = bitcast double %n to i64
  ret i64 %r
}
define i64 @single(i32 %a, i32 %b) {
  %x = bitcast i32 %a to float
  %y = bitcast i32 %b to float
  %s = fadd float %x, %y
  %p = fmul float %s, 3.0
  %w = fpext float %p to double
  %t = fptrunc double %w to float
  %r = bitcast float %t to i32
  %z = zext i32 %r to i64
  ret i64 %z
}
define i64 @cmp(i64 %a, i64 %b) {
  %x = bitcast i64 %a to double
  %y = bitcast i64 %b to double
  %lt = fcmp olt double %x, %y
  %ge = fcmp uge double %x, %y
  %eq = fcmp oeq double %x, %y
  %un = fcmp uno double %x, %y
  %l = zext i1 %lt to i64
  %g = zext i1 %ge to i64
  %e = zext i1 %eq to i64
  %u = zext i1 %un to i64
  %g2 = shl i64 %g, 1
  %e2 = shl i64 %e, 2
  %u2 = shl i64 %u, 3
  %r0 = or i64 %l, %g2
  %r1 = or i64 %r0, %e2
  %r2 = or i64 %r1, %u2
  ret i64 %r2
}
define i64 @conv(i64 %a, i32 signext %b) {
  %x = sitofp i64 %a to double
  %y = sitofp i32 %b to double
  %s = fmul double %x, %y
  %i = fptosi double %s to i64
  %u = uitofp i64 %a to double
  %h = fmul double %u, 5.000000e-01
  %j = fptoui double %h to i64
  %k = fptosi double %y to i32
  %l = sext i32 %k to i64
  %r0 = add i64 %i, %j
  %r1 = add i64 %r0, %l
  ret i64 %r1
}
declare double @llvm.fma.f64(double, double, double)
declare double @llvm.fabs.f64(double)
define i64 @fma(i64 %a, i64 %b, i64 %c) {
  %x = bitcast i64 %a to double
  %y = bitcast i64 %b to double
  %z = bitcast i64 %c to double
  %m = call double @llvm.fma.f64(double %x, double %y, double %z)
  %n = call double @llvm.fabs.f64(double %m)
  %r = bitcast double %n to i64
  ret i64 %r
}
",
    );
    let bits = f64::to_bits;
    let f = |x: f64, y: f64| bits(-(((x + y) * y) / x - 1.5));
    check(&m, "f", &[(&[bits(2.0), bits(3.0)], f(2.0, 3.0)), (&[bits(-0.25), bits(1e10)], f(-0.25, 1e10))]);
    let single = |x: f32, y: f32| u64::from(((x + y) * 3.0).to_bits());
    check(&m, "single", &[(&[u64::from(1.5f32.to_bits()), u64::from(2.25f32.to_bits())], single(1.5, 2.25))]);
    let nan = bits(f64::NAN);
    check(&m, "cmp", &[(&[bits(1.0), bits(2.0)], 1), (&[bits(2.0), bits(1.0)], 2), (&[bits(2.0), bits(2.0)], 6), (&[nan, bits(2.0)], 10)]);
    let conv = |a: u64, b: i32| {
        let i = ((a as i64) as f64 * f64::from(b)) as i64;
        let j = ((a as f64) * 0.5) as u64;
        (i as u64).wrapping_add(j).wrapping_add(i64::from(b) as u64)
    };
    check(
        &m,
        "conv",
        &[
            (&[1000, (-3i64) as u64], conv(1000, -3)),
            (&[(-77i64) as u64, 2], conv((-77i64) as u64, 2)),
            (&[0x8000_0000_0000_0800, 1], conv(0x8000_0000_0000_0800, 1)),
        ],
    );
    check(&m, "fma", &[(&[bits(3.0), bits(-4.0), bits(2.0)], bits(10.0))]);
}

#[test]
fn floating_point_arguments() {
    let m = module(
        "define double @mix(i64 %a, double %x, float %y, i64 %b, double %f3, double %f4, double %f5, double %f6, double %f7, double %f8, double %f9, double %f10, double %f11, double %f12, double %f13, double %m, float %n) {
  %ai = sitofp i64 %a to double
  %bi = sitofp i64 %b to double
  %ye = fpext float %y to double
  %ne = fpext float %n to double
  %s0 = fadd double %ai, %x
  %s1 = fadd double %s0, %ye
  %s2 = fadd double %s1, %bi
  %s3 = fadd double %s2, %f13
  %s4 = fadd double %s3, %m
  %s5 = fadd double %s4, %ne
  ret double %s5
}
define i64 @f(i64 %a) {
  %r = call double @mix(i64 %a, double 1.0, float 2.0, i64 4, double 0.0, double 0.0, double 0.0, double 0.0, double 0.0, double 0.0, double 0.0, double 0.0, double 0.0, double 0.0, double 8.0, double 16.0, float 32.0)
  %i = fptosi double %r to i64
  ret i64 %i
}
",
    );
    check(&m, "f", &[(&[100], 163), (&[(-63i64) as u64], 0)]);
    // A function of any number of arguments gets a double in the list as well: the second
    // doubleword of the list is `r4`.
    let any = module(
        "declare double @any(i64, ...)
define i64 @listed(i64 %a) {
  %x = sitofp i64 %a to double
  %r = call double (i64, ...) @any(i64 %a, double %x, i64 7)
  %i = fptosi double %r to i64
  ret i64 %i
}
",
    );
    let listed = listing(&any, "listed").join("\n");
    assert!(listed.contains("stfd 1, 56(1)\nld 4, 56(1)\nbl "), "{listed}");
}

#[test]
fn the_intrinsics_of_a_register() {
    let m = module(
        "declare i32 @llvm.ctlz.i32(i32, i1)
declare i64 @llvm.ctlz.i64(i64, i1)
declare i32 @llvm.cttz.i32(i32, i1)
declare i64 @llvm.cttz.i64(i64, i1)
declare i16 @llvm.bswap.i16(i16)
declare i32 @llvm.bswap.i32(i32)
declare i64 @llvm.bswap.i64(i64)
declare i64 @llvm.fshl.i64(i64, i64, i64)
declare i32 @llvm.fshl.i32(i32, i32, i32)
declare ptr @llvm.eh.dwarf.cfa(i32)
declare void @llvm.trap()

define i64 @zeros(i64 %a) {
  %t = trunc i64 %a to i32
  %c = call i32 @llvm.ctlz.i32(i32 %t, i1 false)
  %d = call i64 @llvm.ctlz.i64(i64 %a, i1 false)
  %z = zext i32 %c to i64
  %s = shl i64 %z, 8
  %r = or i64 %s, %d
  ret i64 %r
}
define i64 @low(i64 %a) {
  %t = trunc i64 %a to i32
  %c = call i32 @llvm.cttz.i32(i32 %t, i1 false)
  %d = call i64 @llvm.cttz.i64(i64 %a, i1 false)
  %z = zext i32 %c to i64
  %s = shl i64 %z, 8
  %r = or i64 %s, %d
  ret i64 %r
}
define i64 @swap(i64 %a) {
  %t = trunc i64 %a to i32
  %h = trunc i64 %a to i16
  %x = call i16 @llvm.bswap.i16(i16 %h)
  %y = call i32 @llvm.bswap.i32(i32 %t)
  %z = call i64 @llvm.bswap.i64(i64 %a)
  %xe = zext i16 %x to i64
  %ye = zext i32 %y to i64
  %s = add i64 %xe, %ye
  %r = xor i64 %s, %z
  ret i64 %r
}
define i64 @turn(i64 %a, i64 %n) {
  %x = call i64 @llvm.fshl.i64(i64 %a, i64 %a, i64 %n)
  %y = call i64 @llvm.fshl.i64(i64 %a, i64 %a, i64 12)
  %t = trunc i64 %a to i32
  %z = call i32 @llvm.fshl.i32(i32 %t, i32 %t, i32 5)
  %ze = zext i32 %z to i64
  %s = xor i64 %x, %y
  %r = add i64 %s, %ze
  ret i64 %r
}
define i64 @high(i64 %a, i64 %b) {
  %x = zext i64 %a to i128
  %y = zext i64 %b to i128
  %p = mul nuw i128 %x, %y
  %h = lshr i128 %p, 64
  %u = trunc i128 %h to i64
  %sx = sext i64 %a to i128
  %sy = sext i64 %b to i128
  %sp = mul nsw i128 %sx, %sy
  %sh = lshr i128 %sp, 64
  %s = trunc i128 %sh to i64
  %r = xor i64 %u, %s
  ret i64 %r
}
define i64 @entry(i64 %a) {
  %slot = alloca [64 x i8], align 16
  %top = getelementptr inbounds i8, ptr %slot, i64 64
  store i64 %a, ptr %slot, align 8
  %cfa = call ptr @llvm.eh.dwarf.cfa(i32 0)
  %c = ptrtoint ptr %cfa to i64
  %t = ptrtoint ptr %top to i64
  %d = sub i64 %c, %t
  %stop = icmp eq i64 %a, 99
  br i1 %stop, label %bad, label %good
bad:
  call void @llvm.trap()
  unreachable
good:
  ret i64 %d
}
",
    );
    let zeros = |a: u64| u64::from((a as u32).leading_zeros()) << 8 | u64::from(a.leading_zeros());
    check(&m, "zeros", &[(&[0], 32 << 8 | 64), (&[0xffff_0000_0000_1000], zeros(0xffff_0000_0000_1000)), (&[1 << 40], zeros(1 << 40))]);
    let low = |a: u64| u64::from((a as u32).trailing_zeros()) << 8 | u64::from(a.trailing_zeros());
    check(
        &m,
        "low",
        &[(&[0], 32 << 8 | 64), (&[0xffff_0000_0000_1000], low(0xffff_0000_0000_1000)), (&[1 << 40], low(1 << 40)), (&[1], 0)],
    );
    let a = 0x0123_4567_89ab_cdefu64;
    let swap = (u64::from((a as u16).swap_bytes()) + u64::from((a as u32).swap_bytes())) ^ a.swap_bytes();
    check(&m, "swap", &[(&[a], swap)]);
    let turn = |a: u64, n: u32| (a.rotate_left(n) ^ a.rotate_left(12)).wrapping_add(u64::from((a as u32).rotate_left(5)));
    check(&m, "turn", &[(&[a, 0], turn(a, 0)), (&[a, 7], turn(a, 7)), (&[a, 63], turn(a, 63))]);
    let high = |a: u64, b: u64| {
        let u = (u128::from(a) * u128::from(b) >> 64) as u64;
        let s = ((i128::from(a as i64) * i128::from(b as i64)) >> 64) as u64;
        u ^ s
    };
    check(&m, "high", &[(&[a, u64::MAX - 5], high(a, u64::MAX - 5)), (&[1 << 63, 1 << 63], high(1 << 63, 1 << 63))]);
    // The slot is the frame's top: the frame is the linkage and the slot, and nothing more.
    check(&m, "entry", &[(&[1], 0)]);
}

#[test]
fn what_an_assembly_destroys_holds_none_of_its_operands() {
    let m = module(
        "define i64 @f(i64 %a, i64 %b) {
  %x = mul i64 %a, 3
  %y = add i64 %b, 5
  %s = call i64 asm sideeffect \"li 3,0\\0A\\09li 4,0\\0A\\09li 5,0\\0A\\09li 11,0\\0A\\09li 12,0\\0A\\09subf $0,$2,$1\", \"=r,b,b,~{r3},~{r4},~{r5},~{r11},~{r12}\"(i64 %x, i64 %y)
  ret i64 %s
}
",
    );
    check(&m, "f", &[(&[100, 7], 288), (&[1, 1], (-3i64) as u64)]);
    // Nothing is ever in a vector register, so a caller's own are all that matter.
    let m = |n: u32| module(&format!("define void @f() {{\n  call void asm sideeffect \"nop\", \"~{{v{n}}}\"()\n  ret void\n}}\n"));
    assert!(listing(&m(19), "f").iter().any(|line| line.contains("nop")));
    assert!(refusal(&m(20)).contains("destroys `v20`"));
}

#[test]
fn what_is_not_there_at_the_same_time_shares_its_place() {
    let module = "
declare void @llvm.lifetime.start.p0(i64, ptr)
declare void @llvm.lifetime.end.p0(i64, ptr)
define i64 @add(ptr %p, i64 %a) {
  %q = getelementptr i64, ptr %p, i64 63
  store i64 %a, ptr %q
  %v = load i64, ptr %q
  %s = add i64 %v, 1
  ret i64 %s
}
define i64 @after(i64 %a) {
  %x = alloca [64 x i64], align 16
  %y = alloca [64 x i64], align 16
  call void @llvm.lifetime.start.p0(i64 512, ptr %x)
  %r = call i64 @add(ptr %x, i64 %a)
  call void @llvm.lifetime.end.p0(i64 512, ptr %x)
  call void @llvm.lifetime.start.p0(i64 512, ptr %y)
  %s = call i64 @add(ptr %y, i64 %r)
  call void @llvm.lifetime.end.p0(i64 512, ptr %y)
  ret i64 %s
}
define i64 @round(i64 %a) {
entry:
  %x = alloca [64 x i64], align 16
  %y = alloca [64 x i64], align 16
  call void @llvm.lifetime.start.p0(i64 512, ptr %x)
  %r = call i64 @add(ptr %x, i64 %a)
  br label %loop
loop:
  %n = phi i64 [ 0, %entry ], [ %m, %loop ]
  call void @llvm.lifetime.start.p0(i64 512, ptr %y)
  %t = call i64 @add(ptr %y, i64 %n)
  call void @llvm.lifetime.end.p0(i64 512, ptr %y)
  %m = add i64 %n, 1
  %done = icmp eq i64 %m, 5
  br i1 %done, label %out, label %loop
out:
  %q = getelementptr i64, ptr %x, i64 63
  %v = load i64, ptr %q
  call void @llvm.lifetime.end.p0(i64 512, ptr %x)
  ret i64 %v
}
";
    let frame = |function: &str| -> i64 {
        let code = listing(module, function);
        let line = code.iter().find(|line| line.contains("stdu")).expect("a frame").clone();
        line.split(['\t', ' ', ',', '(']).find_map(|word| word.parse::<i64>().ok().filter(|size| *size < 0)).expect("its size").abs()
    };
    assert!((512..1024).contains(&frame("after")), "{}", frame("after"));
    assert!(frame("round") > 1024, "{}", frame("round"));
    check(module, "after", &[(&[5], 7)]);
    check(module, "round", &[(&[77], 77)]);
}

/// More values at once than there are registers: the numbers and addresses among them are made
/// again, and the slots of the others are used again after them.
#[test]
fn more_values_than_registers_keep_what_they_are() {
    let mut module = String::from(
        "declare i64 @none(i64)\ndefine i64 @many(i64 %a, ptr %p) {\n  %s0 = alloca i64\n  store i64 9, ptr %s0\n  %w0 = add i64 0, 0\n",
    );
    for round in 0..3u32 {
        for n in 0..40u32 {
            let _ = writeln!(module, "  %v{round}_{n} = mul i64 %a, {}", 3 + n + 100 * round);
        }
        let _ = writeln!(module, "  %t{round}_0 = load i64, ptr %s0");
        for n in 0..40u32 {
            let _ = writeln!(module, "  %x{round}_{n} = xor i64 %t{round}_{n}, %v{round}_{}", 39 - n);
            let _ = writeln!(module, "  %t{round}_{} = add i64 %x{round}_{n}, {}", n + 1, 0x1_2345 + n);
        }
        let _ = writeln!(module, "  %w{} = add i64 %w{round}, %t{round}_40", round + 1);
    }
    module += "  ret i64 %w3\n}\n";
    let expected = |a: u64| {
        (0..3u64).fold(0u64, |sum, round| {
            sum.wrapping_add((0..40u64).fold(9u64, |t, n| (t ^ a.wrapping_mul(3 + 39 - n + 100 * round)).wrapping_add(0x1_2345 + n)))
        })
    };
    check(&module, "many", &[(&[1, 0], expected(1)), (&[0xdead_beef_0123, 0], expected(0xdead_beef_0123))]);
}

#[test]
fn an_integer_of_sixteen_bytes_in_memory() {
    let m = module(
        "@one = constant i128 9, align 16
define i64 @g() {
  %v = load i128, ptr @one, align 16
  %t = trunc i128 %v to i64
  %high = lshr i128 %v, 64
  %h = trunc i128 %high to i64
  %r = sub i64 %t, %h
  ret i64 %r
}
define i64 @f(i64 %a, i64 %b) {
  %from = alloca [2 x i64], align 16
  %to = alloca i128, align 16
  %second = getelementptr inbounds i8, ptr %from, i64 8
  store i64 %a, ptr %from, align 16
  store i64 %b, ptr %second, align 8
  %v = load i128, ptr %from, align 16
  store i128 %v, ptr %to, align 1
  %w = load i128, ptr %to, align 1
  %high = lshr i128 %w, 64
  %h = trunc i128 %high to i64
  %l = trunc i128 %w to i64
  %m = mul i64 %h, 1000
  %r = add i64 %m, %l
  ret i64 %r
}
",
    );
    check(&m, "f", &[(&[12, 34], 12034)]);
    check(&m, "g", &[(&[], 9)]);
}

#[test]
fn a_constant_of_more_than_64_bits() {
    // The number's upper word is 0x1fff_ffff_ffff_fff8 and its lower one zero; in memory it is one more.
    let m = module(
        "@big = constant i128 42535295865117307785347873339294613505, align 16
define i64 @f(i64 %a, i64 %b) {
  %lo = zext i64 %a to i128
  %hi = zext i64 %b to i128
  %up = shl i128 %hi, 64
  %v = or i128 %up, %lo
  %m = and i128 %v, 42535295865117307785347873339294613504
  %high = lshr i128 %m, 64
  %h = trunc i128 %high to i64
  %l = trunc i128 %m to i64
  %r = add i64 %h, %l
  ret i64 %r
}
define i64 @g() {
  %v = load i128, ptr @big, align 16
  %high = lshr i128 %v, 64
  %h = trunc i128 %high to i64
  %l = trunc i128 %v to i64
  %s = lshr i64 %h, 60
  %r = add i64 %s, %l
  ret i64 %r
}
",
    );
    check(&m, "f", &[(&[7, 0x3000_0000_0000_0000], 0x1000_0000_0000_0000), (&[7, 0x8000_0000_0000_0009], 8)]);
    check(&m, "g", &[(&[], 2)]);
}

#[test]
fn a_place_two_registers_name_and_a_choice_by_a_comparison() {
    let m = module(
        "define i64 @f(i64 %i, i64 %x, i64 %j) {
  %buf = alloca [4 x i64], align 8
  %at = getelementptr inbounds i64, ptr %buf, i64 %i
  store i64 %x, ptr %at, align 8
  %from = getelementptr inbounds i64, ptr %buf, i64 %j
  %v = load i64, ptr %from, align 8
  %less = icmp slt i64 %v, 10
  %r = select i1 %less, i64 %v, i64 10
  ret i64 %r
}
",
    );
    let text = assembly(&[&m]);
    assert!(text.contains("stdx") && text.contains("ldx"), "{text}");
    assert!(
        !text.lines().any(|line| line.starts_with("\tli\t") && line.ends_with(",1")),
        "the comparison is made where the choice is\n{text}"
    );
    check(&m, "f", &[(&[0, 10, 0], 10), (&[2, 5, 2], 5), (&[1, 50, 1], 10), (&[3, 9, 3], 9)]);
}

/// The lines of one function in the assembly of a module.
fn body(module: &str, function: &str) -> String {
    let text = assembly(&[module]);
    let start = text.find(&format!(".L.{function}:\n")).unwrap_or_else(|| panic!("no function {function}\n{text}"));
    let rest = &text[start..];
    rest[..rest.find("\t.section").unwrap_or(rest.len())].to_owned()
}

/// How many instructions of a name the lines have.
fn times(body: &str, name: &str) -> usize {
    body.lines().filter(|line| line.strip_prefix('\t').and_then(|line| line.split('\t').next()) == Some(name)).count()
}

#[test]
fn what_a_block_has_made_it_does_not_make_again() {
    let m = module(
        "@t = global [4 x i32] [i32 10, i32 20, i32 30, i32 40], align 4
@u = global [4 x i32] [i32 1, i32 2, i32 3, i32 4], align 4
@g = global i64 6, align 8
@h = global i16 -2, align 2

define i64 @index(i64 %i) {
  %x = getelementptr inbounds [4 x i32], ptr @t, i64 0, i64 %i
  %y = getelementptr inbounds [4 x i32], ptr @u, i64 0, i64 %i
  %a = load i32, ptr %x, align 4
  %b = load i32, ptr %y, align 4
  %za = zext i32 %a to i64
  %zb = zext i32 %b to i64
  %s = add i64 %za, %zb
  ret i64 %s
}
define i64 @again(i64 %k) {
  %a = load i64, ptr @g, align 8
  %m = mul i64 %a, %k
  %b = load i64, ptr @g, align 8
  %n = mul i64 %b, %k
  %s = add i64 %m, %n
  ret i64 %s
}
define i64 @back(i64 %x, i64 %i) {
  %buf = alloca [4 x i64], align 8
  %at = getelementptr inbounds i64, ptr %buf, i64 %i
  store i64 %x, ptr %at, align 8
  %v = load i64, ptr %at, align 8
  %r = add i64 %v, 1
  ret i64 %r
}
define i64 @low(i64 %x) {
  %slot = alloca i64, align 8
  %w = trunc i64 %x to i32
  store i32 %w, ptr %slot, align 8
  %v = load i32, ptr %slot, align 8
  %b = trunc i64 %x to i8
  %q = getelementptr inbounds i8, ptr %slot, i64 7
  store i8 %b, ptr %q, align 1
  %c = load i8, ptr %q, align 1
  %zv = zext i32 %v to i64
  %zc = zext i8 %c to i64
  %s = shl i64 %zc, 40
  %r = or i64 %zv, %s
  ret i64 %r
}
define i64 @bits(i32 %a) {
  %f = bitcast i32 %a to float
  %d = fadd float %f, %f
  %one = bitcast float %d to i32
  %two = bitcast float %d to i32
  %z = zext i32 %one to i64
  %y = zext i32 %two to i64
  %h = shl i64 %y, 32
  %r = or i64 %z, %h
  ret i64 %r
}
define i64 @narrow() {
  %a = load i16, ptr @h, align 2
  %z = zext i16 %a to i64
  %m = and i64 %z, 65535
  %w = and i64 %m, 4294967295
  ret i64 %w
}
define i64 @numbers(i64 %a, i64 %b) {
  %x = and i64 %a, 81985529216486895
  %y = and i64 %b, 81985529216486895
  %r = xor i64 %x, %y
  ret i64 %r
}
define i64 @joined(i64 %a, i64 %b, i64 %c) {
entry:
  %m = mul i64 %a, %b
  %t = icmp eq i64 %c, 0
  br i1 %t, label %one, label %two
one:
  br label %join
two:
  br label %join
join:
  %p = phi i64 [ 1, %one ], [ 2, %two ]
  %n = mul i64 %a, %b
  %s = add i64 %m, %n
  %r = add i64 %s, %p
  ret i64 %r
}
",
    );
    let index = body(&m, "index");
    assert_eq!(times(&index, "sldi"), 1, "one shift is the place in both tables\n{index}");
    check(&m, "index", &[(&[0], 11), (&[3], 44)]);
    let again = body(&m, "again");
    assert_eq!((times(&again, "mulld"), times(&again, "ld")), (1, 2), "one load past the address, and one product\n{again}");
    check(&m, "again", &[(&[5], 60)]);
    let back = body(&m, "back");
    assert_eq!((times(&back, "stdx"), times(&back, "ldx")), (1, 0), "what was stored is not read back\n{back}");
    check(&m, "back", &[(&[41, 2], 42)]);
    let low = body(&m, "low");
    assert_eq!((times(&low, "lwz"), times(&low, "lbz")), (0, 0), "{low}");
    check(&m, "low", &[(&[0xffee_ddcc_bbaa_9988], 0x8800_bbaa_9988), (&[7], 0x0700_0000_0007)]);
    let bits = body(&m, "bits");
    assert_eq!((times(&bits, "stfs"), times(&bits, "clrldi")), (1, 0), "the bits come over once, with nothing above them\n{bits}");
    check(&m, "bits", &[(&[0x3f80_0000], 0x4000_0000_4000_0000), (&[0xbf00_0000], 0xbf80_0000_bf80_0000)]);
    let narrow = body(&m, "narrow");
    assert_eq!((times(&narrow, "clrldi"), times(&narrow, "andi.")), (0, 0), "a load of sixteen bits has no more\n{narrow}");
    check(&m, "narrow", &[(&[], 0xfffe)]);
    let numbers = body(&m, "numbers");
    assert_eq!(times(&numbers, "lis"), 1, "the number is made once\n{numbers}");
    let f = |a: u64, b: u64| (a ^ b) & 0x0123_4567_89ab_cdef;
    check(&m, "numbers", &[(&[u64::MAX, 0], f(u64::MAX, 0)), (&[0x1111, 0xffff_0000_ffff_0000], f(0x1111, 0xffff_0000_ffff_0000))]);
    let joined = body(&m, "joined");
    assert_eq!(times(&joined, "mulld"), 1, "the product is there whichever way the block is come to\n{joined}");
    check(&m, "joined", &[(&[3, 5, 0], 31), (&[3, 5, 1], 32)]);
}

#[test]
fn what_may_have_changed_is_made_again() {
    let m = module(
        "@g = global i64 5, align 8
@where = global ptr @g, align 8
@v = global i64 100, align 8

define void @set(i64 %x) {
  store i64 %x, ptr @g, align 8
  ret void
}
define void @put(ptr %p, i64 %x) {
  store i64 %x, ptr %p, align 8
  ret void
}
define i64 @other(i64 %x) {
  %p = load ptr, ptr @where, align 8
  %a = load i64, ptr @g, align 8
  store i64 %x, ptr %p, align 8
  %b = load i64, ptr @g, align 8
  %s = shl i64 %a, 8
  %r = add i64 %s, %b
  ret i64 %r
}
define i64 @called(i64 %x) {
  %a = load i64, ptr @g, align 8
  call void @set(i64 %x)
  %b = load i64, ptr @g, align 8
  %s = shl i64 %a, 8
  %r = add i64 %s, %b
  ret i64 %r
}
define i64 @given(i64 %x) {
  %slot = alloca i64, align 8
  store i64 1, ptr %slot, align 8
  call void @put(ptr %slot, i64 %x)
  %r = load i64, ptr %slot, align 8
  ret i64 %r
}
define i64 @kept(i64 %x) {
  %slot = alloca i64, align 8
  store i64 %x, ptr %slot, align 8
  call void @set(i64 3)
  %r = load i64, ptr %slot, align 8
  ret i64 %r
}
define i64 @part(i64 %x) {
  %slot = alloca i64, align 8
  store i64 %x, ptr %slot, align 8
  %q = getelementptr inbounds i8, ptr %slot, i64 3
  store i8 -1, ptr %q, align 1
  %whole = load i64, ptr %slot, align 8
  %half = load i32, ptr %slot, align 8
  %z = zext i32 %half to i64
  %r = xor i64 %whole, %z
  ret i64 %r
}
define i64 @each() {
  %a = load volatile i64, ptr @v, align 8
  %b = load volatile i64, ptr @v, align 8
  %r = add i64 %a, %b
  ret i64 %r
}
define i64 @steps(i64 %a, i64 %n) {
entry:
  %first = mul i64 %a, %a
  br label %head
head:
  %i = phi i64 [ %a, %entry ], [ %next, %head ]
  %sum = phi i64 [ %first, %entry ], [ %more, %head ]
  %k = phi i64 [ 0, %entry ], [ %l, %head ]
  %square = mul i64 %i, %i
  %more = add i64 %sum, %square
  %next = add i64 %i, 1
  %l = add i64 %k, 1
  %on = icmp ult i64 %l, %n
  br i1 %on, label %head, label %done
done:
  %last = mul i64 %i, %i
  %r = add i64 %more, %last
  ret i64 %r
}
define i64 @ways(i64 %a, i64 %c) {
entry:
  %slot = alloca i64, align 8
  store i64 %a, ptr %slot, align 8
  %t = icmp eq i64 %c, 0
  br i1 %t, label %one, label %join
one:
  store i64 9, ptr %slot, align 8
  br label %join
join:
  %r = load i64, ptr %slot, align 8
  ret i64 %r
}
",
    );
    check(&m, "other", &[(&[7], 0x507), (&[1], 0x701)]);
    check(&m, "called", &[(&[7], 0x507), (&[1], 0x701)]);
    check(&m, "given", &[(&[7], 7)]);
    check(&m, "kept", &[(&[7], 7)]);
    let x = 0x0102_0304_0506_0708u64;
    check(&m, "part", &[(&[x], 0x0102_03ff_0506_0708 ^ 0x0102_03ff)]);
    let each = body(&m, "each");
    assert_eq!(times(&each, "ld"), 3, "each load of what may change by itself is made\n{each}");
    check(&m, "each", &[(&[], 200)]);
    // 9 first, then 9, 16 and 25 in the loop, and 25 again after it.
    check(&m, "steps", &[(&[3, 3], 9 + 9 + 16 + 25 + 25), (&[2, 1], 4 + 4 + 4)]);
    check(&m, "ways", &[(&[4, 0], 9), (&[4, 1], 4)]);
}

#[test]
fn inline_assembly() {
    let m = module(
        "define i64 @toc() {
  %t = call i64 asm \"mr $0,2\", \"=r\"()
  ret i64 %t
}
define i64 @sum(i64 %a, i64 %b) {
  %s = call i64 asm sideeffect \"add $0,$1,$2\\0A\\09addi ${0},$0,$3\", \"=&r,r,b,i,~{cr0},~{memory}\"(i64 %a, i64 %b, i32 -2)
  ret i64 %s
}
define i64 @named(i64 %a, i64 %b) {
  %r = call { i64, i64, i64 } asm sideeffect \"add 5,3,4\\0A\\09mr 3,4\\0A\\09li 4,0\\0A\\09li 30,0\", \"={r3},={r4},={r5},{r3},{r4},~{r0},~{r30},~{ctr},~{xer}\"(i64 %a, i64 %b)
  %x = extractvalue { i64, i64, i64 } %r, 0
  %z = extractvalue { i64, i64, i64 } %r, 2
  %s = shl i64 %z, 8
  %t = or i64 %s, %x
  ret i64 %t
}
define i64 @loop(i64 %p, i64 %n) {
  %slot = alloca [4 x i64], align 8
  store i64 3, ptr %slot, align 8
  %q = getelementptr inbounds i64, ptr %slot, i64 1
  store i64 5, ptr %q, align 8
  %r = getelementptr inbounds i64, ptr %slot, i64 2
  store i64 9, ptr %r, align 8
  %a = ptrtoint ptr %slot to i64
  %s = call i64 asm sideeffect \"mtctr $2\\0A\\09addi 12,$1,-8\\0A\\09li $0,0\\0A1:\\09ldu 0,8(12)\\0A\\09add $0,$0,0\\0A\\09bdnz 1b\", \"=&r,b,r,~{r0},~{r12},~{ctr},~{memory}\"(i64 %a, i64 %n)
  ret i64 %s
}
define i64 @callee(i64 %a) {
  %r = mul i64 %a, 3
  ret i64 %r
}
define i64 @calls(i64 %a) {
  %r = call { i64, double } asm sideeffect \"stdu 1,-112(1)\\0A\\09bl callee\\0A\\09nop\\0A\\09addi 1,1,112\", \"={r3},={f1},{r3},{f1},~{r0},~{r4},~{r5},~{r6},~{r7},~{r8},~{r9},~{r10},~{r11},~{r12},~{lr},~{ctr},~{xer},~{cr0},~{cr1},~{cr5},~{cr6},~{cr7},~{f0},~{memory}\"(i64 %a, double 2.5)
  %x = extractvalue { i64, double } %r, 0
  %f = extractvalue { i64, double } %r, 1
  %i = fptosi double %f to i64
  %s = add i64 %x, %i
  %t = add i64 %s, %a
  ret i64 %t
}
define i64 @tied(i64 %a, i64 %b) {
  %r = call i64 asm \"add $0,$0,$1\", \"=r,r,0\"(i64 %b, i64 %a)
  ret i64 %r
}
define i64 @round(i64 %a) {
  %x = bitcast i64 %a to double
  %y = call double asm \"fctiwz $0,$1\", \"=f,f\"(double %x)
  %r = bitcast double %y to i64
  %l = and i64 %r, 4294967295
  ret i64 %l
}
",
    );
    check(&m, "sum", &[(&[5, 9], 12)]);
    check(&m, "named", &[(&[5, 9], 14 << 8 | 9)]);
    check(&m, "loop", &[(&[0, 3], 17), (&[0, 2], 8)]);
    check(&m, "calls", &[(&[7], 21 + 2 + 7)]);
    check(&m, "tied", &[(&[40, 2], 42)]);
    check(&m, "round", &[(&[f64::to_bits(-7.9)], 0xffff_fff9)]);
    // The table of contents is the stub's check as well: here it is only read.
    let toc = support::call(&[&m], &[("toc", &[])])[0];
    assert_eq!(toc & 0xffff, 0x8000 + (toc - 0x8000 & 0xffff), "{toc:#x}");
}

#[test]
fn a_function_as_it_is_written() {
    let m = module(
        "declare i64 @F_other(i64)
define i64 @F_leaf(i64 %a, i64 %b) {
  %s = add i64 %a, %b
  %t = shl i64 %s, 3
  ret i64 %t
}
define i64 @F_caller(i64 %a) {
  %r = call i64 @F_other(i64 %a)
  %s = add i64 %r, %a
  ret i64 %s
}
",
    );
    assert_eq!(listing(&m, "F_leaf"), ["add 3, 3, 4", "sldi 3, 3, 3", "blr"]);
    assert_eq!(
        listing(&m, "F_caller"),
        [
            "mflr 0",
            "std 0, 16(1)",
            "stdu 1, -128(1)",
            "std 31, 112(1)",
            "mr 31, 3",
            "mr 3, 31",
            "bl 0x18",
            "nop",
            "add 3, 3, 31",
            "ld 31, 112(1)",
            "addi 1, 1, 128",
            "ld 0, 16(1)",
            "mtlr 0",
            "blr",
        ]
    );
    let text = assembly(&[&m]);
    assert!(text.contains("\t.section\t.opd\n\t.align\t3\n\t.global\tF_leaf\nF_leaf:\n\t.quad\t.L.F_leaf,.TOC.@tocbase,0\n"), "{text}");
}

#[test]
fn the_object_is_one_a_linker_of_64_bit_programs_reads() {
    let m = module(
        "@G_x = external global i64
declare i64 @F_other(i64)
define i64 @F_caller(i64 %a) {
  %g = load i64, ptr @G_x, align 8
  %r = call i64 @F_other(i64 %g)
  ret i64 %r
}
",
    );
    let object = support::object(&assembly(&[&m]));
    let elf = object.to_elf64().expect("a 64-bit object");
    assert_eq!(elf[..6], [0x7f, b'E', b'L', b'F', 2, 2]);
    let half = |at: usize| usize::from(u16::from_be_bytes([elf[at], elf[at + 1]]));
    let word = |at: usize| u32::from_be_bytes(elf[at..at + 4].try_into().expect("four bytes"));
    let long = |at: usize| u64::from_be_bytes(elf[at..at + 8].try_into().expect("eight bytes")) as usize;
    assert_eq!((half(16), half(18), word(48)), (1, 21, 1), "relocatable, PowerPC64, the first ABI");
    let (start, count, names) = (long(40), half(60), half(62));
    let header = |n: usize, field: usize| long(start + 64 * n + 8 * field);
    let titles = header(names, 3);
    let title = |n: usize| {
        let from = titles + word(start + 64 * n) as usize;
        String::from_utf8_lossy(&elf[from..from + elf[from..].iter().position(|&b| b == 0).expect("a name ends")]).into_owned()
    };
    let named: Vec<String> = (0..count).map(title).collect();
    let find = |name: &str| named.iter().position(|title| title == name).unwrap_or_else(|| panic!("no section {name} in {named:?}"));
    let (text, rela, symtab, strtab) = (find(".text.F_caller"), find(".rela.text.F_caller"), find(".symtab"), find(".strtab"));
    assert_eq!(word(start + 64 * text + 4), 1, "the code is bytes of the program");
    assert_eq!(word(start + 64 * rela + 4), 4, "relocations with addends");
    assert_eq!(word(start + 64 * rela + 44), text as u32, "of the function's section");
    // Each relocation: where, the symbol and the kind, the addend.
    let (at, size) = (header(rela, 3), header(rela, 4));
    let symbol = |n: usize| {
        let from = header(strtab, 3) + word(header(symtab, 3) + 24 * n) as usize;
        String::from_utf8_lossy(&elf[from..from + elf[from..].iter().position(|&b| b == 0).expect("a name ends")]).into_owned()
    };
    let relocs: Vec<(usize, String, usize, usize)> = (0..size / 24)
        .map(|n| at + 24 * n)
        .map(|r| (long(r), symbol(long(r + 8) >> 32), long(r + 8) & 0xffff_ffff, long(r + 16)))
        .collect();
    let call = relocs.iter().find(|reloc| reloc.2 == 10).expect("a call is a 24-bit relative relocation");
    assert_eq!((call.1.as_str(), call.3), ("F_other", 0));
    assert_eq!(call.0 % 4, 0);
    let kinds: Vec<usize> = relocs.iter().map(|reloc| reloc.2).collect();
    assert_eq!(kinds, [50, 64, 10], "the table's entry by its two halves, then the call: {relocs:?}");
    assert!(
        named.contains(&".opd".to_owned()) && named.contains(&".rela.opd".to_owned()) && named.contains(&".toc".to_owned()),
        "{named:?}"
    );
}

#[test]
fn what_is_not_taken_is_refused_by_name() {
    let refused = [
        ("define i128 @f(i128 %a, i128 %b) {\n  %q = udiv i128 %a, %b\n  ret i128 %q\n}\n", "i128"),
        ("define i64 @f(i128 %a) {\n  %t = trunc i128 %a to i64\n  ret i64 %t\n}\n", "i128"),
        ("define i64 @f(i64 %a) {\n  %t = call i64 asm \"mr $0,$1\", \"=r,r,~{cr2}\"(i64 %a)\n  ret i64 %t\n}\n", "cr2"),
        ("define i64 @f(i64 %a) {\n  %t = call i64 asm \"mr $0,$1\", \"=r,m\"(i64 %a)\n  ret i64 %t\n}\n", "`m`"),
        ("define i64 @f(i64 %a) {\n  %t = call i64 asm \"mr $0,${1:L}\", \"=r,r\"(i64 %a)\n  ret i64 %t\n}\n", "modifier"),
        ("define i64 @f(i64 %a, ...) {\n  ret i64 %a\n}\n", "variable"),
        ("define { i64, i64 } @f(ptr %p) {\n  %v = load { i64, i64 }, ptr %p\n  ret { i64, i64 } %v\n}\n", "aggregate"),
        ("define void @f(ptr %p) {\n  %v = load [65 x i64], ptr %p\n  store [65 x i64] %v, ptr %p\n  ret void\n}\n", "more than 64 parts"),
    ];
    for (body, part) in refused {
        let message = refusal(&module(body));
        assert!(message.contains(part), "`{message}` does not name `{part}` for\n{body}");
    }
    let narrow = "target datalayout = \"E-m:e-p:32:32-i64:64-n32-S64\"\ndefine i32 @f(i32 %a) {\n  ret i32 %a\n}\n";
    assert!(refusal(narrow).contains("pointers are not of 64 bits"));
}

#[test]
fn an_integer_of_two_registers() {
    let m = module(
        "define i64 @f(i64 %a, i64 %b) {
  %x = zext i64 %a to i128
  %y = sext i64 %b to i128
  %s = add i128 %x, %y
  %t = shl i128 %s, 70
  %u = sub i128 %t, %x
  %p = mul i128 %u, %y
  %o = xor i128 %p, %s
  %big = icmp ugt i128 %o, %x
  %neg = icmp slt i128 %o, 0
  %h = lshr i128 %o, 64
  %hi = trunc i128 %h to i64
  %lo = trunc i128 %o to i64
  %m = ashr i128 %o, 100
  %mt = trunc i128 %m to i64
  %r0 = xor i64 %hi, %lo
  %r1 = add i64 %r0, %mt
  %bz = zext i1 %big to i64
  %nz = zext i1 %neg to i64
  %r2 = add i64 %r1, %bz
  %r3 = shl i64 %nz, 1
  %r4 = add i64 %r2, %r3
  ret i64 %r4
}
",
    );
    let f = |a: u64, b: u64| {
        let (x, y) = (u128::from(a), i128::from(b as i64) as u128);
        let s = x.wrapping_add(y);
        let o = (s << 70).wrapping_sub(x).wrapping_mul(y) ^ s;
        let r = ((o >> 64) as u64 ^ o as u64).wrapping_add(((o as i128) >> 100) as u64);
        r.wrapping_add(u64::from(o > x)).wrapping_add(u64::from((o as i128) < 0) << 1)
    };
    let cases = [(3u64, 5u64), (0xffff_ffff_ffff_fff0, (-9i64) as u64), (0x0123_4567_89ab_cdef, 0x8000_0000_0000_0001)];
    for (a, b) in cases {
        check(&m, "f", &[(&[a, b], f(a, b))]);
    }
}

#[test]
fn the_rest_of_what_c_makes() {
    let m = module(
        "declare i64 @llvm.smax.i64(i64, i64)
declare i32 @llvm.umin.i32(i32, i32)
declare i64 @llvm.abs.i64(i64, i1)
declare i32 @llvm.fshr.i32(i32, i32, i32)
%pair = type { i64, i32 }

define i64 @pick(i64 %a, i64 %b) {
  %m = call i64 @llvm.smax.i64(i64 %a, i64 %b)
  %ta = trunc i64 %a to i32
  %tb = trunc i64 %b to i32
  %n = call i32 @llvm.umin.i32(i32 %ta, i32 %tb)
  %ab = call i64 @llvm.abs.i64(i64 %a, i1 false)
  %t = call i32 @llvm.fshr.i32(i32 %ta, i32 %ta, i32 8)
  %ne = zext i32 %n to i64
  %te = zext i32 %t to i64
  %x = bitcast i64 %a to double
  %y = bitcast i64 %b to double
  %c = fcmp ogt double %x, %y
  %d = select i1 %c, double %x, double %y
  %db = bitcast double %d to i64
  %r0 = add i64 %m, %ne
  %r1 = add i64 %r0, %ab
  %r2 = xor i64 %r1, %te
  %r3 = add i64 %r2, %db
  ret i64 %r3
}
define void @fill(ptr sret(%pair) %out, i64 %a) {
  store i64 %a, ptr %out, align 8
  %second = getelementptr inbounds %pair, ptr %out, i64 0, i32 1
  %t = trunc i64 %a to i32
  %n = sub i32 0, %t
  store i32 %n, ptr %second, align 8
  ret void
}
define i64 @filled(i64 %a) {
  %slot = alloca %pair, align 8
  %copy = alloca %pair, align 8
  call void @fill(ptr sret(%pair) %slot, i64 %a)
  %big = alloca [40000 x i8], align 1
  %far = getelementptr inbounds i8, ptr %big, i64 39000
  store i8 7, ptr %far, align 1
  %x = load i64, ptr %slot, align 8
  %second = getelementptr inbounds %pair, ptr %slot, i64 0, i32 1
  %y = load i32, ptr %second, align 8
  %ye = sext i32 %y to i64
  %z = load i8, ptr %far, align 1
  %ze = zext i8 %z to i64
  %s = add i64 %x, %ye
  %t = add i64 %s, %ze
  ret i64 %t
}
",
    );
    let pick = |a: u64, b: u64| {
        let m = (a as i64).max(b as i64) as u64;
        let n = u64::from((a as u32).min(b as u32));
        let d = if f64::from_bits(a) > f64::from_bits(b) { a } else { b };
        (m.wrapping_add(n).wrapping_add((a as i64).unsigned_abs()) ^ u64::from((a as u32).rotate_right(8))).wrapping_add(d)
    };
    let (x, y) = (f64::to_bits(-2.5), f64::to_bits(9.0));
    check(&m, "pick", &[(&[x, y], pick(x, y)), (&[y, x], pick(y, x)), (&[5, 3], pick(5, 3))]);
    check(&m, "filled", &[(&[100], 7), (&[0x7_0000_0003], 0x7_0000_0003 - 3 + 7)]);
    let copy = module(
        "declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)
define i64 @copied(ptr %to, ptr %from) {
  call void @llvm.memcpy.p0.p0.i64(ptr %to, ptr %from, i64 24, i1 false)
  ret i64 0
}
",
    );
    let copied = listing(&copy, "copied").join("\n");
    assert!(copied.contains("li 5, 24\nbl "), "the copy is a call of the C function: {copied}");
}

#[test]
fn a_branch_further_than_it_reaches() {
    // Forty thousand bytes of instructions between a conditional branch and its block.
    let padding = "nop\\0A".repeat(10_000);
    let m = module(&format!(
        "define i64 @count(i64 %n) {{
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %j, %loop ]
  %t = phi i64 [ 0, %entry ], [ %u, %loop ]
  call void asm sideeffect \"{padding}nop\", \"\"()
  %u = add i64 %t, %i
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, %n
  br i1 %more, label %loop, label %done
done:
  ret i64 %u
}}
"
    ));
    check(&m, "count", &[(&[10], 45)]);
    let lines = listing(&m, "count");
    assert!(lines.len() > 10_000 && lines.iter().any(|line| line.starts_with("b ")), "the branch back is the opposite one over a `b`");
}

#[test]
fn a_sum_of_an_address_in_a_constant() {
    let m = module(
        "@table = global [3 x i64] [i64 11, i64 22, i64 33], align 8
define i64 @read(i64 %a) {
  %v = load i64, ptr inttoptr (i64 add (i64 ptrtoint (ptr @table to i64), i64 8) to ptr), align 8
  %w = sub i64 add (i64 ptrtoint (ptr @table to i64), i64 16), %a
  %x = add i64 %v, %w
  %y = sub i64 %x, ptrtoint (ptr @table to i64)
  ret i64 %y
}
",
    );
    check(&m, "read", &[(&[5], 22 + 16 - 5)]);
}

#[test]
fn modules_together() {
    let a = module("declare i64 @g(i64)\ndefine i64 @f(i64 %a) {\n  %r = call i64 @g(i64 %a)\n  %s = add i64 %r, 1\n  ret i64 %s\n}\n");
    let b = module("define i64 @g(i64 %a) {\n  %r = mul i64 %a, %a\n  ret i64 %r\n}\n");
    check_in(&[&a, &b], "f", &[(&[12], 145)]);
}

#[test]
fn structs_and_arrays_as_values() {
    let m = module(
        "%pair = type { i32, i64 }
%nest = type { i16, [2 x %pair], double }

define i64 @joined(i64 %a, i64 %b) {
entry:
  %c = icmp ult i64 %a, %b
  br i1 %c, label %one, label %two
one:
  %x = call { i64, double } asm sideeffect \"addi 3,3,1\", \"={r3},={f1},{r3},{f1},~{memory}\"(i64 %a, double 2.0)
  br label %join
two:
  %y = call { i64, double } asm sideeffect \"addi 3,3,2\", \"={r3},={f1},{r3},{f1},~{memory}\"(i64 %b, double 3.0)
  br label %join
join:
  %p = phi { i64, double } [ %x, %one ], [ %y, %two ]
  %i = extractvalue { i64, double } %p, 0
  %f = extractvalue { i64, double } %p, 1
  %g = fptosi double %f to i64
  %s = shl i64 %i, 8
  %r = or i64 %s, %g
  ret i64 %r
}
define i64 @turned(i64 %n) {
entry:
  %p0 = insertvalue { i64, i64 } { i64 undef, i64 1 }, i64 0, 0
  br label %loop
loop:
  %p = phi { i64, i64 } [ %p0, %entry ], [ %q, %loop ]
  %i = phi i64 [ 0, %entry ], [ %j, %loop ]
  %a = extractvalue { i64, i64 } %p, 0
  %b = extractvalue { i64, i64 } %p, 1
  %c = add i64 %a, %b
  %q0 = insertvalue { i64, i64 } poison, i64 %b, 0
  %q = insertvalue { i64, i64 } %q0, i64 %c, 1
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, %n
  br i1 %more, label %loop, label %done
done:
  ret i64 %a
}
define i64 @nested(i64 %a, i64 %b) {
  %slot = alloca %nest, align 8
  %copy = alloca %nest, align 8
  %t = trunc i64 %a to i32
  %x0 = insertvalue %nest zeroinitializer, i32 %t, 1, 1, 0
  %x1 = insertvalue %nest %x0, i64 %b, 1, 1, 1
  %x2 = insertvalue %nest %x1, i16 -3, 0
  %x3 = insertvalue %nest %x2, %pair { i32 7, i64 9 }, 1, 0
  store %nest %x3, ptr %slot, align 8
  %v = load %nest, ptr %slot, align 8
  store %nest %v, ptr %copy, align 8
  %at = getelementptr inbounds %nest, ptr %copy, i64 0, i32 1, i64 1, i32 1
  %m = load i64, ptr %at, align 8
  %first = load i16, ptr %copy, align 8
  %fe = sext i16 %first to i64
  %inner = extractvalue %nest %v, 1
  %one = extractvalue [2 x %pair] %inner, 0, 1
  %two = extractvalue [2 x %pair] %inner, 1, 0
  %te = zext i32 %two to i64
  %c = icmp eq i64 %a, %b
  %s = select i1 %c, [2 x %pair] %inner, [2 x %pair] zeroinitializer
  %fz = freeze [2 x %pair] %s
  %se = extractvalue [2 x %pair] %fz, 0, 1
  %r0 = add i64 %m, %fe
  %r1 = mul i64 %r0, %one
  %r2 = xor i64 %r1, %te
  %r3 = add i64 %r2, %se
  ret i64 %r3
}
define i64 @taken(i64 %z, [2 x i64] %p, i64 %w) {
  %a = extractvalue [2 x i64] %p, 0
  %b = extractvalue [2 x i64] %p, 1
  %s = shl i64 %a, 8
  %t = add i64 %s, %b
  %u = mul i64 %t, %w
  %v = add i64 %u, %z
  ret i64 %v
}
define i64 @given(i64 %a) {
  %slot = alloca [2 x i64], align 8
  store i64 %a, ptr %slot, align 8
  %q = getelementptr inbounds i64, ptr %slot, i64 1
  store i64 5, ptr %q, align 8
  %p = load [2 x i64], ptr %slot, align 8
  %r = call i64 @taken(i64 1, [2 x i64] %p, i64 3)
  ret i64 %r
}
",
    );
    check(&m, "joined", &[(&[5, 9], 6 << 8 | 2), (&[9, 5], 7 << 8 | 3)]);
    check(&m, "turned", &[(&[1], 0), (&[10], 34)]);
    let nested = |a: u64, b: u64| {
        let same = if a == b { 9 } else { 0 };
        (b.wrapping_sub(3).wrapping_mul(9) ^ u64::from(a as u32)).wrapping_add(same)
    };
    check(&m, "nested", &[(&[0x5_8000_0001, 77], nested(0x5_8000_0001, 77)), (&[6, 6], nested(6, 6))]);
    check(&m, "taken", &[(&[1, 2, 3, 4], (2 * 256 + 3) * 4 + 1)]);
    check(&m, "given", &[(&[2], (2 * 256 + 5) * 3 + 1)]);
}

#[test]
fn sums_and_products_that_say_they_are_out_of_range() {
    let mut body = String::new();
    for bits in [8, 16, 32, 64] {
        for op in ["uadd", "usub", "umul", "sadd", "ssub", "smul"] {
            let sat = !op.ends_with("mul");
            body += &format!(
                "declare {{ i{bits}, i1 }} @llvm.{op}.with.overflow.i{bits}(i{bits}, i{bits})
define i64 @{op}{bits}(i64 %a, i64 %b) {{
  %x = trunc i64 %a to i{bits}
  %y = trunc i64 %b to i{bits}
  %p = call {{ i{bits}, i1 }} @llvm.{op}.with.overflow.i{bits}(i{bits} %x, i{bits} %y)
  %v = extractvalue {{ i{bits}, i1 }} %p, 0
  %o = extractvalue {{ i{bits}, i1 }} %p, 1
  %r = select i1 %o, i{bits} 77, i{bits} %v
  %z = zext i{bits} %r to i64
  ret i64 %z
}}
"
            )
            .replace(&format!("trunc i64 %a to i{bits}\n"), &narrowed("a", bits))
            .replace(&format!("trunc i64 %b to i{bits}\n"), &narrowed("b", bits))
            .replace(&format!("zext i{bits} %r to i64\n"), &widened(bits));
            if sat {
                body += &format!(
                    "declare i{bits} @llvm.{op}.sat.i{bits}(i{bits}, i{bits})
define i64 @{op}sat{bits}(i64 %a, i64 %b) {{
  %x = {}  %y = {}  %r = call i{bits} @llvm.{op}.sat.i{bits}(i{bits} %x, i{bits} %y)
  %z = {}  ret i64 %z
}}
",
                    narrowed("a", bits),
                    narrowed("b", bits),
                    widened(bits)
                );
            }
        }
    }
    let m = module(&body);
    let edges =
        [0u64, 1, 5, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, 1 << 62, i64::MAX as u64, 1 << 63, u64::MAX];
    for bits in [8u32, 16, 32, 64] {
        let mask = u64::MAX >> (64 - bits);
        let signed = |v: u64| i128::from(((v << (64 - bits)) as i64) >> (64 - bits));
        let (least, most) = (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1);
        for op in ["uadd", "usub", "umul", "sadd", "ssub", "smul"] {
            let result = |a: u64, b: u64| -> (u64, u64) {
                let (x, y) = if op.starts_with('s') { (signed(a), signed(b)) } else { (i128::from(a & mask), i128::from(b & mask)) };
                let (low, high) = if op.starts_with('s') { (least, most) } else { (0, i128::from(mask)) };
                // The product of two unsigned numbers of 64 bits is the one that 127 bits do
                // not hold; it is out of range all the same.
                let whole = match &op[1..] {
                    "add" => x + y,
                    "sub" => x - y,
                    _ => x.checked_mul(y).unwrap_or(i128::MAX),
                };
                let out = whole < low || whole > high;
                (if out { 77 } else { whole as u64 & mask }, whole.clamp(low, high) as u64 & mask)
            };
            let pairs: Vec<[u64; 2]> = edges.iter().flat_map(|&a| edges.iter().map(move |&b| [a, b])).collect();
            let cases: Vec<(&[u64], u64)> = pairs.iter().map(|pair| (&pair[..], result(pair[0], pair[1]).0)).collect();
            check(&m, &format!("{op}{bits}"), &cases);
            if !op.ends_with("mul") {
                let cases: Vec<(&[u64], u64)> = pairs.iter().map(|pair| (&pair[..], result(pair[0], pair[1]).1)).collect();
                check(&m, &format!("{op}sat{bits}"), &cases);
            }
        }
    }
}

/// An instruction's text that makes an argument of 64 bits one of fewer, and the one that makes
/// a result of 64 bits of it.
fn narrowed(name: &str, bits: u32) -> String {
    if bits == 64 { format!("add i64 %{name}, 0\n") } else { format!("trunc i64 %{name} to i{bits}\n") }
}

fn widened(bits: u32) -> String {
    if bits == 64 { "add i64 %r, 0\n".to_owned() } else { format!("zext i{bits} %r to i64\n") }
}

#[test]
fn bits_counted_values_ordered_and_two_shifted_as_one() {
    let mut body = String::from(
        "declare i64 @llvm.ucmp.i64.i32(i32, i32)
declare i32 @llvm.scmp.i32.i64(i64, i64)
define i64 @order(i64 %a, i64 %b) {
  %x = trunc i64 %a to i32
  %y = trunc i64 %b to i32
  %u = call i64 @llvm.ucmp.i64.i32(i32 %x, i32 %y)
  %s = call i32 @llvm.scmp.i32.i64(i64 %a, i64 %b)
  %se = sext i32 %s to i64
  %h = mul i64 %u, 10
  %r = add i64 %h, %se
  ret i64 %r
}
",
    );
    for bits in [8, 16, 32, 64] {
        let (a, b, r) = (narrowed("a", bits), narrowed("b", bits), widened(bits));
        body += &format!(
            "declare i{bits} @llvm.ctpop.i{bits}(i{bits})
define i64 @count{bits}(i64 %a) {{
  %x = {a}  %r = call i{bits} @llvm.ctpop.i{bits}(i{bits} %x)
  %z = {r}  ret i64 %z
}}
"
        );
        for way in ["fshl", "fshr"] {
            body += &format!(
                "declare i{bits} @llvm.{way}.i{bits}(i{bits}, i{bits}, i{bits})
define i64 @{way}{bits}(i64 %a, i64 %b, i64 %c) {{
  %x = {a}  %y = {b}  %n = {}  %r = call i{bits} @llvm.{way}.i{bits}(i{bits} %x, i{bits} %y, i{bits} %n)
  %z = {r}  ret i64 %z
}}
define i64 @{way}by{bits}(i64 %a, i64 %b) {{
  %x = {a}  %y = {b}  %r = call i{bits} @llvm.{way}.i{bits}(i{bits} %x, i{bits} %y, i{bits} 5)
  %z = {r}  ret i64 %z
}}
",
                narrowed("c", bits)
            );
        }
    }
    let m = module(&body);
    let order = |a: u64, b: u64| (10 * (a as u32).cmp(&(b as u32)) as i64 + (a as i64).cmp(&(b as i64)) as i64) as u64;
    let (x, y) = (0x8123_4567_89ab_cdefu64, 0x7edc_ba98_f654_3210u64);
    check(&m, "order", &[(&[x, y], order(x, y)), (&[y, x], order(y, x)), (&[x, x], 0), (&[1 << 32, 0], 1)]);
    for bits in [8u32, 16, 32, 64] {
        let mask = u64::MAX >> (64 - bits);
        let ones = |a: u64| u64::from((a & mask).count_ones());
        check(&m, &format!("count{bits}"), &[(&[x], ones(x)), (&[u64::MAX], ones(u64::MAX)), (&[0], 0)]);
        let both = |a: u64, b: u64| u128::from(a & mask) << bits | u128::from(b & mask);
        let left = |a: u64, b: u64, n: u32| ((both(a, b) << (n % bits)) >> bits) as u64 & mask;
        let right = |a: u64, b: u64, n: u32| (both(a, b) >> (n % bits)) as u64 & mask;
        for n in [0u32, 1, 7, 8, 31, 63, 64, 100] {
            check(&m, &format!("fshl{bits}"), &[(&[x, y, u64::from(n)], left(x, y, n))]);
            check(&m, &format!("fshr{bits}"), &[(&[x, y, u64::from(n)], right(x, y, n))]);
        }
        check(&m, &format!("fshlby{bits}"), &[(&[x, y], left(x, y, 5))]);
        check(&m, &format!("fshrby{bits}"), &[(&[x, y], right(x, y, 5))]);
    }
}

#[test]
fn bits_the_other_way_round() {
    let mut body = String::new();
    for bits in [8, 16, 20, 32, 64] {
        body += &format!(
            "declare i{bits} @llvm.bitreverse.i{bits}(i{bits})
define i64 @turn{bits}(i64 %a) {{
  %x = {}  %r = call i{bits} @llvm.bitreverse.i{bits}(i{bits} %x)
  %z = {}  ret i64 %z
}}
",
            narrowed("a", bits),
            widened(bits)
        );
    }
    let m = module(&body);
    for bits in [8u32, 16, 20, 32, 64] {
        let values = [0u64, 1, u64::MAX, 0x8123_4567_89ab_cdef, 0x7edc_ba98_f654_3210];
        let cases: Vec<(&[u64], u64)> = values.iter().map(|a| (std::slice::from_ref(a), (a << (64 - bits)).reverse_bits())).collect();
        check(&m, &format!("turn{bits}"), &cases);
    }
}

#[test]
fn the_class_of_a_number() {
    // Each class by itself, those of a real program, none and all.
    let masks: Vec<u32> = (0..10).map(|bit| 1 << bit).chain([959, 3, 516, 264, 96, 0, 1023]).collect();
    let mut body = String::from("declare i1 @llvm.is.fpclass.f32(float, i32)\ndeclare i1 @llvm.is.fpclass.f64(double, i32)\n");
    for mask in &masks {
        body += &format!(
            "define i64 @single{mask}(i64 %a) {{
  %w = trunc i64 %a to i32
  %x = bitcast i32 %w to float
  %c = call i1 @llvm.is.fpclass.f32(float %x, /* (words) */ i32 {mask})
  %r = zext i1 %c to i64
  ret i64 %r
}}
define i64 @double{mask}(i64 %a) {{
  %x = bitcast i64 %a to double
  %c = call i1 @llvm.is.fpclass.f64(double %x, i32 {mask})
  %r = zext i1 %c to i64
  ret i64 %r
}}
"
        );
    }
    let m = module(&body);
    // A number of each class, in the order of the mask's bits, and the ends of some. There is no
    // signalling single: the processor's `lfs` keeps it so, and the interpreter's makes it quiet.
    let singles = [
        (0x7fc0_0000u64, 1),
        (0xffff_ffff, 1),
        (0xff80_0000, 2),
        (0xff7f_ffff, 3),
        (0x8080_0000, 3),
        (0x807f_ffff, 4),
        (0x8000_0001, 4),
        (0x8000_0000, 5),
        (0, 6),
        (1, 7),
        (0x007f_ffff, 7),
        (0x0080_0000, 8),
        (0x7f7f_ffff, 8),
        (0x7f80_0000, 9),
    ];
    let doubles = [
        (0x7ff0_0000_0000_0001u64, 0),
        (0xfff7_ffff_ffff_ffff, 0),
        (0x7ff8_0000_0000_0000, 1),
        (u64::MAX, 1),
        (0xfff0_0000_0000_0000, 2),
        (0xbff0_0000_0000_0000, 3),
        (0x800f_ffff_ffff_ffff, 4),
        (1 << 63, 5),
        (0, 6),
        (0x000f_ffff_ffff_ffff, 7),
        (0x0010_0000_0000_0000, 8),
        (0x7ff0_0000_0000_0000, 9),
    ];
    for mask in &masks {
        for (kind, numbers) in [("single", &singles[..]), ("double", &doubles[..])] {
            let cases: Vec<(&[u64], u64)> =
                numbers.iter().map(|(number, class)| (std::slice::from_ref(number), u64::from(mask >> class & 1))).collect();
            check(&m, &format!("{kind}{mask}"), &cases);
        }
    }
}

#[test]
fn constants_that_are_no_numbers() {
    let doubles = [
        ("+qnan", 0x7ff8_0000_0000_0000u64),
        ("-qnan", 0xfff8_0000_0000_0000),
        ("-nan(0x7FFFFFFFFFFFF)", u64::MAX),
        ("+nan(0x5)", 0x7ff8_0000_0000_0005),
        ("+snan(0x1)", 0x7ff0_0000_0000_0001),
        ("-snan(0x7FFFFFFFFFFFF)", 0xfff7_ffff_ffff_ffff),
        ("+inf", 0x7ff0_0000_0000_0000),
        ("-inf", 0xfff0_0000_0000_0000),
    ];
    let singles = [
        ("+qnan", 0x7fc0_0000u64),
        ("-qnan", 0xffc0_0000),
        ("-nan(0x3FFFFF)", 0xffff_ffff),
        ("+nan(0x5)", 0x7fc0_0005),
        ("+inf", 0x7f80_0000),
        ("-inf", 0xff80_0000),
    ];
    let mut body = String::new();
    for (ty, size, numbers) in [("double", 64, &doubles[..]), ("float", 32, &singles[..])] {
        for (at, (word, _)) in numbers.iter().enumerate() {
            let result = if size == 64 { "add i64 %b, 0" } else { "zext i32 %b to i64" };
            body += &format!(
                "@{ty}at{at} = global {ty} {word}, align 8
define i64 @{ty}{at}() {{
  %p = alloca {ty}, align 8
  store {ty} {word}, ptr %p, align 8
  %b = load i{size}, ptr %p, align 8
  %g = load i{size}, ptr @{ty}at{at}, align 8
  %d = icmp ne i{size} %b, %g
  %r = {result}
  %s = select i1 %d, i64 7, i64 %r
  ret i64 %s
}}
"
            );
        }
    }
    let m = module(&body);
    for (ty, numbers) in [("double", &doubles[..]), ("float", &singles[..])] {
        for (at, (_, bits)) in numbers.iter().enumerate() {
            check(&m, &format!("{ty}{at}"), &[(&[], *bits)]);
        }
    }
    let error = refusal("define float @f() {\n  ret float +snan(0x1)\n}\n");
    assert!(error.contains("`+snan` of this type"), "{error}");
}

/// The branches of a listing, calls and returns apart: where each one is, where it goes, and
/// whether it is the `b` that always goes.
fn branches(lines: &[String]) -> Vec<(u64, u64, bool)> {
    let branch = |(n, line): (usize, &String)| {
        let (name, operands) = line.split_once(' ')?;
        let to = operands.rsplit(' ').next()?.strip_prefix("0x")?;
        let jumps = name.starts_with('b') && !matches!(name, "bl" | "bla");
        jumps.then(|| (4 * n as u64, u64::from_str_radix(to, 16).expect("a branch names where it goes"), name == "b"))
    };
    lines.iter().enumerate().filter_map(branch).collect()
}

#[test]
fn a_loop_tests_where_it_turns_back() {
    let m = module(LOOPS);
    // The test is above the body in the source: the body is written first and the test ends
    // it, so a pass is the one branch, and a `b` goes in to the test once.
    check(&m, "sum", &[(&[0], 0), (&[1], 0), (&[2], 1), (&[10], 45), (&[1000], 499_500)]);
    let found = branches(&listing(&m, "sum"));
    let back: Vec<_> = found.iter().filter(|(at, to, _)| to <= at).collect();
    assert!(matches!(back[..], [(_, _, false)]), "one branch back, and not a `b`: {found:x?}");
    let (bottom, top) = (back[0].0, back[0].1);
    assert!(!found.iter().any(|&(at, ..)| top <= at && at < bottom), "no other branch in a pass: {found:x?}");
    assert_eq!(found.iter().filter(|(.., always)| *always).count(), 1, "the way in: {found:x?}");
    // The test is at the bottom in the source, and the moves of the way back were in a block
    // of their own: they are above the branch, and nothing jumps.
    check(&m, "count", &[(&[0], 0), (&[1], 0), (&[10], 45)]);
    let found = branches(&listing(&m, "count"));
    assert!(matches!(found[..], [(at, to, false)] if to <= at), "{found:x?}");
    // What the way out reads is not written by a move put above the branch.
    check(&m, "past", &[(&[0], 0), (&[1], 0), (&[10], 9)]);
}

#[test]
fn loops_of_other_shapes_and_blocks_that_only_moved() {
    let m = module(LOOPS);
    let none = (-1i64) as u64;
    check(&m, "first", &[(&[0, 5], none), (&[3, 50], none), (&[10, 50], 8), (&[10, 0], 1), (&[1, 0], none)]);
    let found = branches(&listing(&m, "first"));
    assert_eq!(found.iter().filter(|(at, to, always)| to <= at && !always).count(), 1, "the test ends the loop: {found:x?}");
    check(&m, "grid", &[(&[0, 5], 0), (&[5, 0], 0), (&[1, 1], 0), (&[4, 5], 60), (&[10, 10], 2025), (&[2, 3], 3)]);
    let found = branches(&listing(&m, "grid"));
    assert!(!found.iter().any(|&(at, to, always)| to <= at && always), "each loop turns back by its test: {found:x?}");
    // A ring entered in two places is left as it is.
    let middle = |a: u64, n: u64| {
        let (mut i, mut s, mut at_x) = if a == 0 { (0u64, 0u64, true) } else { (100, 5, false) };
        loop {
            if at_x {
                i += 1;
                s += i;
            }
            i += 2;
            s += i;
            if i >= n {
                return s;
            }
            at_x = true;
        }
    };
    let cases: Vec<([u64; 2], u64)> =
        [(0, 0), (0, 1), (0, 4), (0, 50), (1, 0), (1, 103), (1, 120)].into_iter().map(|(a, n)| ([a, n], middle(a, n))).collect();
    let cases: Vec<(&[u64], u64)> = cases.iter().map(|(args, result)| (&args[..], *result)).collect();
    check(&m, "middle", &cases);
    check(&m, "kinds", &[(&[0], 0), (&[1], 1), (&[4], 1111), (&[6], 1122), (&[40], 11_110)]);
    // Two ways that each only moved a value to where they meet: one move is above the
    // branch, and neither way jumps.
    check(&m, "either", &[(&[1, 5], 3), (&[5, 1], 3), (&[2, 9], 6), (&[9, 2], 6), (&[4, 4], 12)]);
    let found = branches(&listing(&m, "either"));
    assert!(!found.iter().any(|&(.., always)| always), "{found:x?}");
    check(&m, "pick", &[(&[1, 5], 9), (&[5, 1], 6), (&[3, 3], 6)]);
}

/// The instructions of a listing from where each branch back goes to the branch: the loops,
/// the innermost first where one is in another.
fn loops(lines: &[String]) -> Vec<&[String]> {
    let mut loops: Vec<&[String]> = lines
        .iter()
        .enumerate()
        .filter_map(|(n, line)| {
            let target = line.rsplit_once("0x").filter(|_| line.starts_with('b') && !line.starts_with("bl "))?.1;
            let target = usize::from_str_radix(target, 16).ok()? / 4;
            (target <= n).then(|| &lines[target..=n])
        })
        .collect();
    loops.sort_by_key(|body| body.len());
    loops
}

fn has(body: &[String], name: &str) -> bool {
    body.iter().any(|line| line.split(' ').next() == Some(name))
}

#[test]
fn what_stays_the_same_in_a_loop_is_made_once_before_it() {
    let m = module(
        "@data = global [4 x i64] [i64 3, i64 5, i64 7, i64 11], align 8
@table = global [4 x i64] [i64 100, i64 200, i64 300, i64 400], align 8
define i64 @f(i64 %n, i64 %k) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %j, %loop ]
  %t = phi i64 [ 0, %entry ], [ %u, %loop ]
  %a = and i64 %i, 3
  %q = getelementptr [4 x i64], ptr @data, i64 0, i64 %a
  %x = load i64, ptr %q, align 8
  %m = mul i64 %k, 12345678901
  %y = xor i64 %x, 81985529216486895
  %g = getelementptr [4 x i64], ptr @table, i64 0, i64 %a
  %w = load i64, ptr %g, align 8
  %z = add i64 %y, %w
  %v = add i64 %z, %m
  %c = icmp ugt i64 %v, 2147483648
  %e = zext i1 %c to i64
  %s = add i64 %v, %e
  %u = add i64 %t, %s
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, %n
  br i1 %more, label %loop, label %done
done:
  ret i64 %u
}
define i64 @s(i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %j, %loop ]
  %t = phi double [ 1.0, %entry ], [ %u, %loop ]
  %p = fmul double %t, 1.5
  %u = fadd double %p, 0.3
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, %n
  br i1 %more, label %loop, label %done
done:
  %b = bitcast double %u to i64
  ret i64 %b
}
",
    );
    let f = |n: u64, k: u64| {
        (0..n).fold(0u64, |t, i| {
            let at = (i & 3) as usize;
            let v = ([3u64, 5, 7, 11][at] ^ 0x0123_4567_89ab_cdef)
                .wrapping_add([100, 200, 300, 400][at])
                .wrapping_add(k.wrapping_mul(12_345_678_901));
            t.wrapping_add(v).wrapping_add(u64::from(v > 0x8000_0000))
        })
    };
    check(&m, "f", &[(&[1, 2], f(1, 2)), (&[9, 0x1234_5678_9abc], f(9, 0x1234_5678_9abc)), (&[6, u64::MAX], f(6, u64::MAX))]);
    let s = |n: u64| (0..n).fold(1.0f64, |t, _| t * 1.5 + 0.3).to_bits();
    check(&m, "s", &[(&[1], s(1)), (&[12], s(12))]);
    // The numbers, the address of the table and the product are made before the loop: in it are
    // the loads and the sums.
    let lines = listing(&m, "f");
    let body = loops(&lines)[0];
    assert!(has(body, "ldx") && has(body, "add"), "{body:#?}");
    for made in ["lis", "ori", "oris", "mulld", "addis"] {
        assert!(!has(body, made) && has(&lines, made), "`{made}` in the loop, or nowhere\n{lines:#?}");
    }
    // A double is made through the frame: the loop multiplies and adds, and reads nothing.
    let lines = listing(&m, "s");
    let body = loops(&lines)[0];
    assert!(has(body, "fmul") && !has(body, "lfd") && !has(body, "std") && has(&lines, "lfd"), "{lines:#?}");
}

#[test]
fn a_loop_come_to_from_two_blocks_and_one_in_another() {
    // The header of the outer loop is come to from two blocks, so what is made before it has a
    // block of its own; the numbers a phi chooses between are each made once, and the phi still
    // changes on every pass.
    let m = module(
        "define i64 @g(i64 %n, i64 %c) {
entry:
  %z = icmp eq i64 %c, 0
  br i1 %z, label %outer, label %other
other:
  br label %outer
outer:
  %o = phi i64 [ 0, %entry ], [ 0, %other ], [ %o2, %latch ]
  %acc = phi i64 [ 0, %entry ], [ 7, %other ], [ %acc3, %latch ]
  br label %inner
inner:
  %i = phi i64 [ 0, %outer ], [ %j, %join ]
  %t = phi i64 [ %acc, %outer ], [ %u, %join ]
  %odd = and i64 %i, 1
  %is = icmp eq i64 %odd, 0
  br i1 %is, label %even, label %join
even:
  br label %join
join:
  %pick = phi i64 [ 4886718345, %even ], [ 78187493530, %inner ]
  %e = add i64 %t, %pick
  %u = xor i64 %e, 1311768467463790320
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, 5
  br i1 %more, label %inner, label %latch
latch:
  %acc3 = add i64 %u, %o
  %o2 = add i64 %o, 1
  %again = icmp ult i64 %o2, %n
  br i1 %again, label %outer, label %done
done:
  ret i64 %acc3
}
",
    );
    let g = |n: u64, c: u64| {
        let mut acc: u64 = if c == 0 { 0 } else { 7 };
        let mut o = 0u64;
        loop {
            for i in 0..5u64 {
                let pick: u64 = if i & 1 == 0 { 4_886_718_345 } else { 78_187_493_530 };
                acc = acc.wrapping_add(pick) ^ 0x1234_5678_9abc_def0;
            }
            acc = acc.wrapping_add(o);
            o += 1;
            if o >= n {
                return acc;
            }
        }
    };
    check(&m, "g", &[(&[1, 0], g(1, 0)), (&[1, 1], g(1, 1)), (&[4, 0], g(4, 0)), (&[7, 9], g(7, 9))]);
    let lines = listing(&m, "g");
    let found = loops(&lines);
    assert_eq!(found.len(), 2, "{lines:#?}");
    for body in found {
        assert!(has(body, "xor") && !has(body, "lis") && !has(body, "sldi"), "{lines:#?}");
    }
}

#[test]
fn what_a_loop_reads_from_memory_stays_in_it() {
    // The address is the same on every pass, and is nothing a load may read where the loop
    // does not come to the load: the load stays where it is.
    let m = module(
        "@cell = global i64 41, align 8
define i64 @h(i64 %n, i64 %none) {
entry:
  %no = icmp ne i64 %none, 0
  %p = select i1 %no, ptr null, ptr @cell
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %j, %next ]
  %t = phi i64 [ 0, %entry ], [ %u, %next ]
  br i1 %no, label %next, label %read
read:
  %x = load i64, ptr %p, align 8
  %d = udiv i64 1000, %x
  br label %next
next:
  %v = phi i64 [ 1, %loop ], [ %d, %read ]
  %u = add i64 %t, %v
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, %n
  br i1 %more, label %loop, label %done
done:
  ret i64 %u
}
",
    );
    check(&m, "h", &[(&[5, 1], 5), (&[5, 0], 5 * (1000 / 41)), (&[1, 0], 1000 / 41)]);
    let lines = listing(&m, "h");
    let body = loops(&lines)[0];
    assert!(has(body, "ld") && has(body, "divdu"), "{lines:#?}");
}

#[test]
fn an_address_made_far_from_a_loop_is_made_again_before_it() {
    // More values live through the loop than there are registers, and the address of the array
    // lives longest of all: it would be made on every pass where the loop reads it.
    let mut body = String::from("@vals = global [30 x i64] [");
    body += &(1..=30).map(|n| format!("i64 {}", n * 1000)).collect::<Vec<_>>().join(", ");
    body += "], align 8\ndefine i64 @w(i64 %n) {\nentry:\n  %a = alloca [8 x i64], align 8\n";
    for k in 0..8 {
        body += &format!("  %s{k} = getelementptr [8 x i64], ptr %a, i64 0, i64 {k}\n  store i64 {}, ptr %s{k}, align 8\n", 3 * k + 1);
    }
    for k in 0..30 {
        body += &format!("  %p{k} = getelementptr [30 x i64], ptr @vals, i64 0, i64 {k}\n  %v{k} = load i64, ptr %p{k}, align 8\n");
    }
    body += "  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %j, %loop ]
  %t = phi i64 [ 0, %entry ], [ %u, %loop ]
  %k = and i64 %i, 7
  %q = getelementptr [8 x i64], ptr %a, i64 0, i64 %k
  %x = load i64, ptr %q, align 8
  %u = add i64 %t, %x
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, %n
  br i1 %more, label %loop, label %done
done:
  %r0 = add i64 %u, 0
";
    for k in 0..30 {
        body += &format!("  %r{} = add i64 %r{k}, %v{k}\n", k + 1);
    }
    body += "  %k2 = and i64 %n, 7
  %q2 = getelementptr [8 x i64], ptr %a, i64 0, i64 %k2
  %x2 = load i64, ptr %q2, align 8
  %r = add i64 %r30, %x2
  ret i64 %r
}
";
    let m = module(&body);
    let w = |n: u64| (0..n).map(|i| 3 * (i & 7) + 1).sum::<u64>() + (1..=30).map(|n| n * 1000).sum::<u64>() + 3 * (n & 7) + 1;
    check(&m, "w", &[(&[1], w(1)), (&[13], w(13)), (&[200], w(200))]);
    let lines = listing(&m, "w");
    let body = loops(&lines)[0];
    let address = |line: &String| line.starts_with("addi ") && line.contains(", 1, ");
    assert!(has(body, "ldx") && !body.iter().any(address) && lines.iter().any(address), "{lines:#?}");
}

/// Calls each function of a module with each row of arguments, and checks what each gives
/// against what `expected` says of the function's place in `names` and the row.
fn check_all(m: &str, names: &[String], rows: &[Vec<u64>], expected: impl Fn(usize, &[u64]) -> u64) {
    let calls: Vec<(&str, &[u64])> = names.iter().flat_map(|name| rows.iter().map(move |row| (name.as_str(), row.as_slice()))).collect();
    // One program writes out no more results than a number of an instruction counts.
    let results: Vec<u64> = calls.chunks(2000).flat_map(|calls| call(&[m], calls)).collect();
    for ((n, (name, row)), result) in calls.iter().enumerate().zip(results) {
        let wanted = expected(n / rows.len(), row);
        assert_eq!(result, wanted, "{name}{row:x?} gave {result:#x}, not {wanted:#x}\n{}", assembly(&[m]));
    }
}

const PREDICATES: [&str; 14] = ["oeq", "ogt", "oge", "olt", "ole", "one", "ord", "ueq", "ugt", "uge", "ult", "ule", "une", "uno"];

fn predicate(name: &str, x: f64, y: f64) -> bool {
    let unordered = x.is_nan() || y.is_nan();
    match name {
        "oeq" => x == y,
        "ogt" => x > y,
        "oge" => x >= y,
        "olt" => x < y,
        "ole" => x <= y,
        "one" => !unordered && x != y,
        "ord" => !unordered,
        "ueq" => unordered || x == y,
        "ugt" => unordered || x > y,
        "uge" => unordered || x >= y,
        "ult" => unordered || x < y,
        "ule" => unordered || x <= y,
        "une" => unordered || x != y,
        _ => unordered,
    }
}

#[test]
fn a_comparison_of_fractions_is_tested_where_it_is_made() {
    let mut body = String::new();
    let mut names = Vec::new();
    for p in PREDICATES {
        let _ = write!(
            body,
            "define i64 @br_{p}(i64 %a, i64 %b) {{
entry:
  %x = bitcast i64 %a to double
  %y = bitcast i64 %b to double
  %c = fcmp {p} double %x, %y
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}}
define i64 @pick_{p}(i64 %a, i64 %b) {{
  %x = bitcast i64 %a to double
  %y = bitcast i64 %b to double
  %c = fcmp {p} double %x, %y
  %r = select i1 %c, i64 1, i64 0
  ret i64 %r
}}
define i64 @single_{p}(i32 %a, i32 %b) {{
  %x = bitcast i32 %a to float
  %y = bitcast i32 %b to float
  %c = fcmp {p} float %x, %y
  %z = zext i1 %c to i64
  ret i64 %z
}}
"
        );
        names.extend([format!("br_{p}"), format!("pick_{p}")]);
    }
    let m = module(&body);
    let values = [1.0, 2.0, -0.0, 0.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -f64::NAN, f64::from_bits(0x7ff0_0000_0000_0001)];
    let rows: Vec<Vec<u64>> = values.iter().flat_map(|x| values.iter().map(move |y| vec![x.to_bits(), y.to_bits()])).collect();
    check_all(&m, &names, &rows, |n, row| u64::from(predicate(PREDICATES[n / 2], f64::from_bits(row[0]), f64::from_bits(row[1]))));
    // The singles, with what is above their 32 bits not theirs.
    let names: Vec<String> = PREDICATES.iter().map(|p| format!("single_{p}")).collect();
    let singles = [1.0f32, -1.0, 0.0, -0.0, f32::INFINITY, f32::NAN, f32::from_bits(0xff80_0001)];
    let rows: Vec<Vec<u64>> = singles
        .iter()
        .flat_map(|x| singles.iter().map(move |y| vec![0xdead_beef_0000_0000 | u64::from(x.to_bits()), u64::from(y.to_bits())]))
        .collect();
    check_all(&m, &names, &rows, |n, row| {
        u64::from(predicate(PREDICATES[n], f64::from(f32::from_bits(row[0] as u32)), f64::from(f32::from_bits(row[1] as u32))))
    });

    // One comparison and one branch, with no number made of the comparison in between.
    let text = assembly(&[&module(
        "define double @f(double %x, double %y) {
  %c = fcmp ogt double %x, %y
  %r = select i1 %c, double %x, double %y
  ret double %r
}
define i64 @g(double %x, double %y) {
entry:
  %c = fcmp ule double %x, %y
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
",
    )]);
    assert_eq!(text.matches("fcmpu").count(), 2, "{text}");
    assert!(!text.contains("cmpdi") && text.matches("li\t").count() == 2, "{text}");
}

#[test]
fn a_nan_asked_of_its_bits_is_asked_of_the_unit() {
    let m = module(
        "declare float @llvm.fabs.f32(float)
declare double @llvm.fabs.f64(double)
define i64 @number(i32 %a) {
entry:
  %x = bitcast i32 %a to float
  %f = call float @llvm.fabs.f32(float %x)
  %b = bitcast float %f to i32
  %c = icmp ult i32 %b, 2139095041
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @nan(i32 %a) {
  %x = bitcast i32 %a to float
  %f = call float @llvm.fabs.f32(float %x)
  %b = bitcast float %f to i32
  %c = icmp ugt i32 %b, 2139095040
  %r = select i1 %c, i64 1, i64 0
  ret i64 %r
}
define i64 @signed(i32 %a) {
  %x = bitcast i32 %a to float
  %f = call float @llvm.fabs.f32(float %x)
  %b = bitcast float %f to i32
  %c = icmp sge i32 %b, 2139095041
  %z = zext i1 %c to i64
  ret i64 %z
}
define i64 @masked(i32 %a) {
entry:
  %m = and i32 %a, 2147483647
  %c = icmp ule i32 %m, 2139095040
  %x = bitcast i32 %a to float
  %y = fadd float %x, %x
  %b = bitcast float %y to i32
  %d = and i32 %b, 2147483647
  %e = icmp ule i32 %d, 2139095040
  %g = and i1 %c, %e
  br i1 %g, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @double(i64 %a) {
entry:
  %x = bitcast i64 %a to double
  %f = call double @llvm.fabs.f64(double %x)
  %b = bitcast double %f to i64
  %c = icmp ugt i64 %b, 9218868437227405312
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @finite(i32 %a) {
entry:
  %x = bitcast i32 %a to float
  %f = call float @llvm.fabs.f32(float %x)
  %b = bitcast float %f to i32
  %c = icmp ult i32 %b, 2139095040
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @both(i32 %a) {
  %x = bitcast i32 %a to float
  %f = call float @llvm.fabs.f32(float %x)
  %b = bitcast float %f to i32
  %c = icmp ugt i32 %b, 2139095040
  %r = select i1 %c, i32 2143289344, i32 %b
  %z = zext i32 %r to i64
  ret i64 %z
}
",
    );
    let singles: [u32; 14] = [
        0,
        0x8000_0000,
        0x3f80_0000,
        0xbf80_0000,
        0x7f7f_ffff,
        0x7f80_0000,
        0xff80_0000,
        0x7f80_0001,
        0xff80_0001,
        0x7fc0_0000,
        0xffc0_0000,
        0x7fff_ffff,
        0xffff_ffff,
        0x0000_0001,
    ];
    let names: Vec<String> = ["number", "nan", "signed", "masked", "finite", "both"].map(str::to_owned).to_vec();
    // What is above the 32 bits of an argument is not the argument's.
    let rows: Vec<Vec<u64>> =
        singles.iter().flat_map(|&bits| [vec![u64::from(bits)], vec![0xffff_ffff_0000_0000 | u64::from(bits)]]).collect();
    check_all(&m, &names, &rows, |n, row| {
        let bits = row[0] as u32;
        let nan = f32::from_bits(bits).is_nan();
        match n {
            0 | 3 => u64::from(!nan),
            1 | 2 => u64::from(nan),
            4 => u64::from(f32::from_bits(bits).is_finite()),
            _ if nan => 0x7fc0_0000,
            _ => u64::from(bits & 0x7fff_ffff),
        }
    });
    let doubles = [
        0u64,
        1 << 63,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        0xfff8_0000_0000_0000,
        u64::MAX,
        0x3ff0_0000_0000_0000,
    ];
    let rows: Vec<Vec<u64>> = doubles.iter().map(|&bits| vec![bits]).collect();
    check_all(&m, &["double".to_owned()], &rows, |_, row| u64::from(f64::from_bits(row[0]).is_nan()));

    // The unit is asked of the register itself: nothing crosses to the integers for it.
    let text = assembly(&[&module(
        "declare float @llvm.fabs.f32(float)
define i64 @f(float %x) {
entry:
  %f = call float @llvm.fabs.f32(float %x)
  %b = bitcast float %f to i32
  %c = icmp ult i32 %b, 2139095041
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
",
    )]);
    assert!(text.contains("fcmpu\t0,1,1") && (text.contains("bun") || text.contains("bnu")), "{text}");
    assert!(!text.contains("fabs") && !text.contains("stfs") && !text.contains("cmpl"), "{text}");
}

#[test]
fn flags_that_only_branches_read_are_branches() {
    let m = module(
        "define i64 @either(i64 %a, i64 %b) {
entry:
  %x = icmp eq i64 %a, 0
  %y = icmp eq i64 %b, 0
  %c = or i1 %x, %y
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @both(i64 %a, i64 %b) {
entry:
  %x = icmp slt i64 %a, %b
  %y = icmp ne i64 %b, 5
  %c = and i1 %x, %y
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @neither(i64 %a, i64 %b) {
entry:
  %x = icmp ult i64 %a, %b
  %y = icmp sgt i64 %a, -3
  %o = or i1 %x, %y
  %c = xor i1 %o, true
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @nested(i64 %a, i64 %b) {
entry:
  %x = icmp eq i64 %a, 0
  %y = icmp eq i64 %b, 0
  %o = or i1 %x, %y
  %z = icmp ugt i64 %a, %b
  %c = and i1 %o, %z
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @pairs(i64 %a, i64 %b) {
entry:
  %x = icmp eq i64 %a, 0
  %y = icmp slt i64 %b, 0
  %p = and i1 %x, %y
  %z = icmp ugt i64 %a, %b
  %w = icmp ne i64 %b, 7
  %q = and i1 %z, %w
  %c = or i1 %p, %q
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @kept(i64 %a, i64 %b) {
entry:
  %x = icmp eq i64 %a, 0
  %y = icmp slt i64 %b, 0
  %c = or i1 %x, %y
  %n = xor i1 %x, true
  %k = zext i1 %n to i64
  br i1 %c, label %yes, label %no
yes:
  %r = add i64 %k, 10
  ret i64 %r
no:
  %s = select i1 %n, i64 %a, i64 %b
  ret i64 %s
}
define i64 @made(i64 %a, i64 %b) {
  %x = icmp eq i64 %a, 0
  %y = icmp slt i64 %b, 0
  %o = or i1 %x, %y
  %n = icmp eq i1 %o, false
  %m = and i1 %o, true
  %zn = zext i1 %n to i64
  %zm = zext i1 %m to i64
  %zx = zext i1 %x to i64
  %m2 = shl i64 %zm, 1
  %x4 = shl i64 %zx, 2
  %r0 = or i64 %zn, %m2
  %r = or i64 %r0, %x4
  ret i64 %r
}
define i64 @logical(i64 %a, i64 %b) {
entry:
  %x = icmp eq i64 %a, 0
  %y = icmp slt i64 %b, 0
  %z = icmp ugt i64 %a, %b
  %p = select i1 %x, i1 %y, i1 false
  %c = select i1 %p, i1 true, i1 %z
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  %k = zext i1 %p to i64
  ret i64 %k
}
define i64 @chosen(i64 %a, i64 %b) {
  %x = icmp eq i64 %a, 0
  %y = icmp slt i64 %b, 0
  %z = icmp ugt i64 %a, %b
  %p = and i1 %x, %y
  %c = or i1 %p, %z
  %r = select i1 %c, i64 %a, i64 77
  %d = xor i1 %c, true
  %s = select i1 %d, i64 -5, i64 %r
  ret i64 %s
}
",
    );
    let values = [0u64, 1, 5, 7, u64::MAX, (-3i64) as u64, (-4i64) as u64, 1 << 63, i64::MAX as u64];
    let rows: Vec<Vec<u64>> = values.iter().flat_map(|&a| values.iter().map(move |&b| vec![a, b])).collect();
    let names: Vec<String> =
        ["either", "both", "neither", "nested", "pairs", "made", "chosen", "logical", "kept"].map(str::to_owned).to_vec();
    check_all(&m, &names, &rows, |n, row| {
        let (a, b) = (row[0], row[1]);
        let (sa, sb) = (a as i64, b as i64);
        match n {
            0 => u64::from(a == 0 || b == 0),
            1 => u64::from(sa < sb && b != 5),
            2 => u64::from(!(a < b || sa > -3)),
            3 => u64::from((a == 0 || b == 0) && a > b),
            4 => u64::from((a == 0 && sb < 0) || (a > b && b != 7)),
            5 => u64::from(!(a == 0 || sb < 0)) | u64::from(a == 0 || sb < 0) << 1 | u64::from(a == 0) << 2,
            6 if (a == 0 && sb < 0) || a > b => a,
            6 => (-5i64) as u64,
            7 => u64::from((a == 0 && sb < 0) || a > b),
            _ if a == 0 || sb < 0 => u64::from(a != 0) + 10,
            _ => a,
        }
    });
    // Two comparisons and two branches: no number is made of either, and none of the two.
    let text = assembly(&[&module(
        "define i64 @f(i64 %a, i64 %b) {
entry:
  %x = icmp eq i64 %a, 0
  %y = icmp eq i64 %b, 0
  %c = or i1 %x, %y
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
",
    )]);
    assert_eq!(text.matches("cmpdi").count(), 2, "{text}");
    assert!(!text.contains("or\t") && !text.contains("clrldi") && !text.contains(".LU"), "{text}");
    // Either of two pairs is four comparisons and four branches, and a choice between two
    // numbers is one of them and then the other where the comparison says so.
    let text = assembly(&[&module(
        "define i64 @f(i64 %a, i64 %b) {
entry:
  %x = icmp eq i64 %a, 0
  %y = icmp slt i64 %b, 0
  %z = icmp ugt i64 %a, %b
  %w = icmp eq i64 %b, 7
  %p = select i1 %x, i1 %y, i1 false
  %q = and i1 %z, %w
  %c = select i1 %p, i1 true, i1 %q
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @g(i64 %a) {
  %x = icmp sgt i64 %a, 9
  %r = select i1 %x, i64 3, i64 4
  ret i64 %r
}
",
    )]);
    let count = |name: &str| {
        let body = &text[text.find(&format!(".L{name}$0:")).expect("the function")..];
        body[..body.find("\tblr").expect("its end")].lines().filter(|line| line.starts_with('\t')).count()
    };
    // The fifth of the second is the copy to the register of the result.
    assert_eq!((count("f"), count("g")), (9, 5), "{text}");
    // A comparison of fractions for greater or equal is one comparison read twice.
    let text = assembly(&[&module(
        "define i64 @f(double %x, double %y) {
entry:
  %c = fcmp oge double %x, %y
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
",
    )]);
    assert_eq!(text.matches("fcmpu").count(), 1, "{text}");
}

#[test]
fn words_are_compared_as_words_and_numbers_of_two_halves_in_two_instructions() {
    let mut body = String::from(
        "define i64 @loaded(ptr %p, i32 %b) {
  %a = load i32, ptr %p, align 4
  %c = icmp eq i32 %a, %b
  %d = icmp ult i32 %a, %b
  %e = icmp slt i32 %a, %b
  %x = zext i1 %c to i64
  %y = zext i1 %d to i64
  %z = zext i1 %e to i64
  %y2 = shl i64 %y, 1
  %z2 = shl i64 %z, 2
  %r0 = or i64 %x, %y2
  %r = or i64 %r0, %z2
  ret i64 %r
}
define i64 @at(i64 %a, i32 %b) {
  %slot = alloca i32, align 4
  %t = trunc i64 %a to i32
  store i32 %t, ptr %slot, align 4
  %r = call i64 @loaded(ptr %slot, i32 %b)
  ret i64 %r
}
",
    );
    let conds = ["eq", "ne", "ult", "ule", "ugt", "uge", "slt", "sle", "sgt", "sge"];
    let numbers: [i64; 6] = [70000, -70000, 0x7f80_0001, 65536, -32769, 0x1234_8000];
    let mut names = Vec::new();
    for cond in conds {
        for (n, number) in numbers.iter().enumerate() {
            let _ = write!(
                body,
                "define i64 @whole_{cond}_{n}(i64 %a) {{
entry:
  %c = icmp {cond} i64 %a, {number}
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}}
define i64 @word_{cond}_{n}(i32 %a) {{
  %c = icmp {cond} i32 %a, {number}
  %r = select i1 %c, i64 1, i64 0
  ret i64 %r
}}
define i64 @sign_{cond}_{n}(i32 %a) {{
  %w = sext i32 %a to i64
  %c = icmp {cond} i64 %w, {number}
  %r = select i1 %c, i64 1, i64 0
  ret i64 %r
}}
define i64 @wide_{cond}_{n}(i32 %a) {{
  %w = zext i32 %a to i64
  %c = icmp {cond} i64 %w, {}
  %r = select i1 %c, i64 1, i64 0
  ret i64 %r
}}
",
                number & 0xffff_ffff
            );
            names.extend([format!("whole_{cond}_{n}"), format!("word_{cond}_{n}"), format!("sign_{cond}_{n}"), format!("wide_{cond}_{n}")]);
        }
    }
    let m = module(&body);
    let holds = |cond: &str, a: i64, b: i64| match cond {
        "eq" => a == b,
        "ne" => a != b,
        "ult" => (a as u64) < b as u64,
        "ule" => a as u64 <= b as u64,
        "ugt" => a as u64 > b as u64,
        "uge" => a as u64 >= b as u64,
        "slt" => a < b,
        "sle" => a <= b,
        "sgt" => a > b,
        _ => a >= b,
    };
    // Round each number, the ends of the 32-bit and the 64-bit ranges, and the same low words
    // under other high ones.
    let mut values: Vec<u64> = vec![0, 1, u64::MAX, 1 << 63, i64::MAX as u64, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, 0x1_0000_0000];
    for number in numbers {
        for near in [-1, 0, 1] {
            let value = (number + near) as u64;
            values.extend([value, value & 0xffff_ffff, value ^ 0x1_0000_0000, value.wrapping_add(1 << 48)]);
        }
    }
    let rows: Vec<Vec<u64>> = values.iter().map(|&a| vec![a]).collect();
    check_all(&m, &names, &rows, |n, row| {
        let (cond, number) = (conds[n / 4 / numbers.len()], numbers[n / 4 % numbers.len()]);
        let a = row[0];
        u64::from(match n % 4 {
            0 => holds(cond, a as i64, number),
            // An `icmp` of 32 bits is of the low words, as unsigned numbers or as signed ones.
            1 => {
                let (x, y) = (a as u32, number as u32);
                if cond.starts_with('s') {
                    holds(cond, i64::from(x as i32), i64::from(y as i32))
                } else {
                    holds(cond, i64::from(x), i64::from(y))
                }
            }
            2 => holds(cond, i64::from(a as u32 as i32), number),
            _ => holds(cond, i64::from(a as u32), number & 0xffff_ffff),
        })
    });
    let words = [0u64, 1, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, 5];
    let rows: Vec<Vec<u64>> = words
        .iter()
        .flat_map(|&a| words.iter().flat_map(move |&b| [vec![a, b], vec![a | 0xabcd_0000_0000_0000, b | 0x1_0000_0000]]))
        .collect();
    check_all(&m, &["at".to_owned()], &rows, |_, row| {
        let (a, b) = (row[0] as u32, row[1] as u32);
        u64::from(a == b) | u64::from(a < b) << 1 | u64::from((a as i32) < (b as i32)) << 2
    });

    // The loaded word and the argument's are compared as they are, and a number of two halves
    // is one subtraction and one comparison.
    let text = assembly(&[&module(
        "define i64 @f(ptr %p, i32 %b) {
entry:
  %a = load i32, ptr %p, align 4
  %c = icmp ult i32 %a, %b
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
define i64 @g(i64 %a) {
entry:
  %c = icmp eq i64 %a, 2139095041
  br i1 %c, label %yes, label %no
yes:
  ret i64 1
no:
  ret i64 0
}
",
    )]);
    assert!(text.contains("cmplw\t") && !text.contains("clrldi"), "{text}");
    assert!(text.contains("addis\t0,3,-32640\n\tcmpdi\t0,1") && !text.contains("ori"), "{text}");
}

#[test]
fn shifts_and_masks_that_are_one_instruction() {
    let m = module(
        "define i64 @word(i64 %a) {
  %l = shl i64 %a, 32
  %r = ashr i64 %l, 32
  ret i64 %r
}
define i64 @next(i64 %a) {
  %l = shl i64 %a, 32
  %n = add i64 %l, 4294967296
  %r = ashr i64 %n, 32
  ret i64 %r
}
define i64 @before(i64 %a) {
  %l = shl i64 %a, 32
  %n = add i64 %l, -12884901888
  %r = lshr i64 %n, 32
  ret i64 %r
}
define i64 @half(i64 %a) {
  %l = shl i64 %a, 48
  %r = ashr i64 %l, 48
  ret i64 %r
}
define i64 @byte(i64 %a) {
  %l = shl i64 %a, 56
  %r = lshr i64 %l, 56
  ret i64 %r
}
define i64 @odd(i64 %a) {
  %l = shl i64 %a, 13
  %r = ashr i64 %l, 13
  ret i64 %r
}
define i64 @index(i64 %a) {
  %l = shl i64 %a, 3
  %r = and i64 %l, 4294967288
  ret i64 %r
}
define i64 @field(i64 %a) {
  %l = shl i64 %a, 4
  %r = and i64 %l, 4080
  ret i64 %r
}
define i64 @wide(i64 %a) {
  %l = shl i64 %a, 40
  %r = and i64 %l, 280375465082880
  ret i64 %r
}
define i64 @low(i64 %a) {
  %l = lshr i64 %a, 5
  %r = and i64 %l, 255
  ret i64 %r
}
define i64 @run(i64 %a) {
  %l = lshr i64 %a, 3
  %r = and i64 %l, 8184
  ret i64 %r
}
define i64 @high(i64 %a) {
  %l = lshr i64 %a, 40
  %r = and i64 %l, 240
  ret i64 %r
}
define i64 @cut(i64 %a) {
  %l = and i64 %a, 65535
  %r = lshr i64 %l, 3
  ret i64 %r
}
define i64 @scaled(i32 %a) {
  %w = zext i32 %a to i64
  %r = shl i64 %w, 2
  ret i64 %r
}
define i64 @lost(i64 %a) {
  %l = and i64 %a, 72057594037927935
  %r = shl i64 %l, 12
  ret i64 %r
}
",
    );
    let names: Vec<String> =
        ["word", "next", "before", "half", "byte", "odd", "index", "field", "wide", "low", "run", "high", "cut", "scaled", "lost"]
            .map(str::to_owned)
            .to_vec();
    let values = [
        0u64,
        1,
        u64::MAX,
        1 << 63,
        0x7fff_ffff,
        0x8000_0000,
        0xffff_ffff,
        0x0123_4567_89ab_cdef,
        0xfedc_ba98_7654_3210,
        0x8000_8000_8080_8080,
    ];
    let rows: Vec<Vec<u64>> = values.iter().map(|&a| vec![a]).collect();
    check_all(&m, &names, &rows, |n, row| {
        let a = row[0];
        match n {
            0 => i64::from(a as i32) as u64,
            1 => i64::from((a as i32).wrapping_add(1)) as u64,
            2 => u64::from((a as u32).wrapping_sub(3)),
            3 => i64::from(a as i16) as u64,
            4 => a & 0xff,
            5 => (((a << 13) as i64) >> 13) as u64,
            6 => (a << 3) & 0xffff_fff8,
            7 => (a << 4) & 0xff0,
            8 => (a << 40) & 0xff00_0000_0000,
            9 => (a >> 5) & 0xff,
            10 => (a >> 3) & 0x1ff8,
            11 => (a >> 40) & 0xf0,
            12 => (a & 0xffff) >> 3,
            13 => (a & 0xffff_ffff) << 2,
            _ => (a & 0x00ff_ffff_ffff_ffff) << 12,
        }
    });
    // One instruction each, but for the one that adds, which is two, and the ones that have
    // none.
    let text = assembly(&[&m]);
    let of = |name: &str| {
        let from = text.find(&format!(".L.{name}:")).expect("the function is there");
        let body = &text[from..];
        body[..body.find("\tblr").expect("it returns")].lines().filter(|line| line.starts_with('\t')).count()
    };
    for name in ["word", "half", "byte", "index", "field", "wide", "low", "run", "cut", "scaled"] {
        assert_eq!(of(name), 1, "{name}\n{text}");
    }
    assert_eq!(of("next"), 2, "{text}");
    assert_eq!(of("before"), 2, "{text}");
}

#[test]
fn a_word_loaded_for_its_sign_is_loaded_with_it() {
    let m = module(
        "@words = global [4 x i32] [i32 -2, i32 2147483647, i32 -2147483648, i32 7], align 4
@halves = global [4 x i16] [i16 -2, i16 32767, i16 -32768, i16 7], align 2
@packed = global [8 x i8] c\"\\01\\FF\\FF\\FF\\FB\\02\\FF\\FA\", align 1
define i64 @word(i64 %i) {
  %p = getelementptr inbounds [4 x i32], ptr @words, i64 0, i64 %i
  %v = load i32, ptr %p, align 4
  %r = sext i32 %v to i64
  ret i64 %r
}
define i64 @half(i64 %i) {
  %p = getelementptr inbounds [4 x i16], ptr @halves, i64 0, i64 %i
  %v = load i16, ptr %p, align 2
  %r = sext i16 %v to i64
  ret i64 %r
}
define i64 @unaligned(ptr %base) {
  %p = getelementptr inbounds i8, ptr %base, i64 1
  %v = load i32, ptr %p, align 1
  %q = getelementptr inbounds i8, ptr %base, i64 6
  %h = load i16, ptr %q, align 1
  %a = sext i32 %v to i64
  %b = sext i16 %h to i64
  %r = mul i64 %a, %b
  ret i64 %r
}
define i64 @odd() {
  %r = call i64 @unaligned(ptr @packed)
  ret i64 %r
}
define i64 @slot(i64 %a) {
  %s = alloca [3 x i32], align 4
  %p = getelementptr inbounds [3 x i32], ptr %s, i64 0, i64 1
  store i64 %a, ptr %s, align 4
  %v = load i32, ptr %p, align 4
  %r = sext i32 %v to i64
  ret i64 %r
}
define i64 @twice(ptr %p) {
  %v = load i32, ptr %p, align 4
  %s = sext i32 %v to i64
  %z = zext i32 %v to i64
  %r = add i64 %s, %z
  ret i64 %r
}
define i64 @through() {
  %r = call i64 @twice(ptr @words)
  ret i64 %r
}
",
    );
    check(&m, "word", &[(&[0], (-2i64) as u64), (&[1], 0x7fff_ffff), (&[2], (-0x8000_0000i64) as u64), (&[3], 7)]);
    check(&m, "half", &[(&[0], (-2i64) as u64), (&[1], 0x7fff), (&[2], (-0x8000i64) as u64), (&[3], 7)]);
    check(&m, "odd", &[(&[], 30)]);
    check(&m, "slot", &[(&[0x1234_5678_8765_4321], 0xffff_ffff_8765_4321), (&[0xffff_ffff_0000_0009], 9)]);
    check(&m, "through", &[(&[], 0xffff_fffe_u64.wrapping_sub(2))]);
    let text = assembly(&[&m]);
    assert!(text.contains("lwa") && text.contains("lha") && text.contains("lwax"), "{text}");
    assert_eq!(text.matches("extsw").count(), 1, "only where the word is read both ways\n{text}");
    assert!(!text.contains("extsh"), "{text}");
}

#[test]
fn a_number_goes_where_it_is_wanted_and_a_branch_past_a_jump_is_one_branch() {
    let m = module(
        "define i64 @f(i64 %a, i64 %b) {
entry:
  %c = icmp slt i64 %a, %b
  br i1 %c, label %hop, label %other
hop:
  br label %far
other:
  %x = add i64 %a, 1
  ret i64 %x
far:
  ret i64 %b
}
define i64 @g(i64 %a) {
entry:
  %c = icmp eq i64 %a, 0
  br i1 %c, label %one, label %two
one:
  br label %join
two:
  br label %join
join:
  %p = phi i64 [ 70000, %one ], [ 5, %two ]
  %r = add i64 %p, %a
  ret i64 %r
}
",
    );
    check(&m, "f", &[(&[1, 2], 2), (&[2, 1], 3), (&[(-1i64) as u64, 0], 0), (&[5, 5], 6)]);
    check(&m, "g", &[(&[0], 70000), (&[3], 8)]);
    let text = assembly(&[&m]);
    let f = &text[text.find(".L.f:").expect("f is there")..text.find(".L.g:").expect("g is there")];
    assert!(!f.contains("\tb\t"), "{f}");
    let g = &text[text.find(".L.g:").expect("g is there")..];
    assert!(!g.contains("\tmr\t"), "{g}");
}
