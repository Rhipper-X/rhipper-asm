//! Integer code: each fixture is IR written here, compiled for the SH-4 and the SH-2, run on
//! the interpreter, and compared with the same function in Rust.

#![allow(clippy::many_single_char_names, reason = "the names are those of the IR beside them")]

#[path = "support/loops.rs"]
mod loops;
mod support;

use support::{check, check_wide};

#[test]
fn arithmetic() {
    let module = "
define i32 @arith(i32 %a, i32 %b) {
entry:
  %s = add nsw i32 %a, %b
  %d = sub i32 %a, %b
  %m = mul i32 %s, %d
  %x = xor i32 %m, 305419896
  %sh = shl i32 %x, 5
  %l = lshr i32 %x, 27
  %r = or i32 %sh, %l
  %n = and i32 %r, -16711936
  %as = ashr i32 %n, 3
  %t = add i32 %as, -7
  %u = sub i32 1000, %t
  %w = ashr i32 %u, 19
  %q = xor i32 %w, %u
  ret i32 %q
}";
    let arith = |a: u32, b: u32| {
        let m = a.wrapping_add(b).wrapping_mul(a.wrapping_sub(b));
        let x = m ^ 0x1234_5678;
        let n = x.rotate_left(5) & 0xff00_ff00;
        let t = ((n as i32 >> 3) as u32).wrapping_sub(7);
        let u = 1000u32.wrapping_sub(t);
        ((u as i32 >> 19) as u32) ^ u
    };
    let cases: Vec<(u32, u32)> = vec![(0, 0), (1, 2), (0xffff_ffff, 7), (123_456, 654_321), (0x8000_0000, 0x7fff_ffff)];
    let expected: Vec<([u32; 2], u32)> = cases.iter().map(|&(a, b)| ([a, b], arith(a, b))).collect();
    let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check(module, "arith", &cases);
}

#[test]
fn narrow_integers() {
    // The upper bits of a narrow value are not the value's: each operation that reads them
    // widens first.
    let module = "
define i32 @narrow(i32 %a, i32 %b) {
entry:
  %x = trunc i32 %a to i8
  %y = trunc i32 %b to i8
  %s = add i8 %x, %y
  %lt = icmp slt i8 %s, %y
  %u = lshr i8 %s, 2
  %v = ashr i8 %s, 1
  %zu = zext i8 %u to i32
  %sv = sext i8 %v to i32
  %h = trunc i32 %a to i16
  %hs = sext i16 %h to i32
  %hz = zext i16 %h to i32
  %bit = zext i1 %lt to i32
  %t1 = add i32 %zu, %sv
  %t2 = xor i32 %hs, %hz
  %t3 = add i32 %t1, %t2
  %t4 = shl i32 %bit, 30
  %r = add i32 %t3, %t4
  ret i32 %r
}";
    let narrow = |a: u32, b: u32| {
        let (x, y) = (a as u8, b as u8);
        let s = x.wrapping_add(y);
        let lt = (s as i8) < (y as i8);
        let (u, v) = (s >> 2, (s as i8) >> 1);
        let h = a as u16;
        let t1 = u32::from(u).wrapping_add(v as i32 as u32);
        let t2 = (h as i16 as i32 as u32) ^ u32::from(h);
        t1.wrapping_add(t2).wrapping_add(u32::from(lt) << 30)
    };
    let inputs = [(0u32, 0u32), (0x1234_5678, 0x9abc_def0), (0xff, 1), (0x7f, 1), (0x8080, 0x80), (0xffff_ffff, 0xffff_ffff)];
    let expected: Vec<([u32; 2], u32)> = inputs.iter().map(|&(a, b)| ([a, b], narrow(a, b))).collect();
    let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check(module, "narrow", &cases);
}

#[test]
fn comparisons_and_selects() {
    let module = "
define i32 @pick(i32 %a, i32 %b) {
entry:
  %c1 = icmp slt i32 %a, %b
  %c2 = icmp ult i32 %a, %b
  %c3 = icmp eq i32 %a, %b
  %c4 = icmp sge i32 %a, 100
  %c5 = icmp ugt i32 %b, 5
  %c6 = icmp sle i32 %a, 0
  %c7 = icmp ne i32 %b, 77
  %c8 = icmp sgt i32 %b, 0
  %s1 = select i1 %c1, i32 1, i32 0
  %s2 = select i1 %c2, i32 2, i32 0
  %s3 = select i1 %c3, i32 4, i32 0
  %s4 = select i1 %c4, i32 8, i32 0
  %s5 = select i1 %c5, i32 16, i32 0
  %s6 = select i1 %c6, i32 32, i32 0
  %s7 = select i1 %c7, i32 64, i32 0
  %s8 = select i1 %c8, i32 128, i32 0
  %o1 = or i32 %s1, %s2
  %o2 = or i32 %s3, %s4
  %o3 = or i32 %s5, %s6
  %o4 = or i32 %s7, %s8
  %o5 = or i32 %o1, %o2
  %o6 = or i32 %o3, %o4
  %r = or i32 %o5, %o6
  %both = and i1 %c1, %c5
  %m = call i32 @llvm.smax.i32(i32 %a, i32 %b)
  %n = call i32 @llvm.umin.i32(i32 %a, i32 %b)
  %ab = call i32 @llvm.abs.i32(i32 %a, i1 false)
  %x = select i1 %both, i32 %m, i32 %n
  %y = add i32 %x, %ab
  %z = shl i32 %y, 8
  %out = xor i32 %z, %r
  ret i32 %out
}
declare i32 @llvm.smax.i32(i32, i32)
declare i32 @llvm.umin.i32(i32, i32)
declare i32 @llvm.abs.i32(i32, i1)
";
    let pick = |a: u32, b: u32| {
        let (sa, sb) = (a as i32, b as i32);
        let flags = [sa < sb, a < b, a == b, sa >= 100, b > 5, sa <= 0, b != 77, sb > 0];
        let r = flags.iter().enumerate().fold(0u32, |r, (n, &flag)| r | u32::from(flag) << n);
        let x = if flags[0] && flags[4] { sa.max(sb) as u32 } else { a.min(b) };
        (x.wrapping_add(sa.wrapping_abs() as u32) << 8) ^ r
    };
    let inputs = [(0u32, 0u32), (1, 2), (2, 1), (100, 77), (0xffff_fff0, 6), (5, 0xffff_ffff), (0x8000_0000, 0x7fff_ffff), (77, 77)];
    let expected: Vec<([u32; 2], u32)> = inputs.iter().map(|&(a, b)| ([a, b], pick(a, b))).collect();
    let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check(module, "pick", &cases);
}

#[test]
fn loops_with_phis() {
    // `swap` has two phis that trade values on the back edge: moves that happen at once.
    let module = "
define i32 @squares(i32 %n) {
entry:
  %none = icmp eq i32 %n, 0
  br i1 %none, label %done, label %loop
loop:
  %i = phi i32 [ 0, %entry ], [ %next, %loop ]
  %sum = phi i32 [ 0, %entry ], [ %sum2, %loop ]
  %sq = mul i32 %i, %i
  %sum2 = add i32 %sum, %sq
  %next = add nuw i32 %i, 1
  %more = icmp ult i32 %next, %n
  br i1 %more, label %loop, label %done
done:
  %r = phi i32 [ 0, %entry ], [ %sum2, %loop ]
  ret i32 %r
}

define i32 @swap(i32 %n, i32 %x, i32 %y) {
entry:
  br label %loop
loop:
  %a = phi i32 [ %x, %entry ], [ %b, %loop ]
  %b = phi i32 [ %y, %entry ], [ %a, %loop ]
  %i = phi i32 [ 0, %entry ], [ %i1, %loop ]
  %i1 = add i32 %i, 1
  %c = icmp slt i32 %i1, %n
  br i1 %c, label %loop, label %out
out:
  %d = shl i32 %a, 4
  %r = sub i32 %d, %b
  ret i32 %r
}

define i32 @rotate3(i32 %n) {
entry:
  br label %loop
loop:
  %a = phi i32 [ 1, %entry ], [ %b, %loop ]
  %b = phi i32 [ 2, %entry ], [ %c, %loop ]
  %c = phi i32 [ 3, %entry ], [ %a, %loop ]
  %i = phi i32 [ %n, %entry ], [ %i1, %loop ]
  %i1 = add i32 %i, -1
  %go = icmp sgt i32 %i1, 0
  br i1 %go, label %loop, label %out
out:
  %t = mul i32 %a, 100
  %u = mul i32 %b, 10
  %v = add i32 %t, %u
  %r = add i32 %v, %c
  ret i32 %r
}";
    let squares = |n: u32| (0..n).fold(0u32, |sum, i| sum.wrapping_add(i.wrapping_mul(i)));
    check(module, "squares", &[(&[0], 0), (&[1], squares(1)), (&[10], squares(10)), (&[1000], squares(1000))]);
    let swap = |n: u32, x: u32, y: u32| {
        let (a, b) = if n.max(1) % 2 == 1 { (x, y) } else { (y, x) };
        (a << 4).wrapping_sub(b)
    };
    check(
        module,
        "swap",
        &[(&[1, 3, 5], swap(1, 3, 5)), (&[2, 3, 5], swap(2, 3, 5)), (&[7, 100, 9], swap(7, 100, 9)), (&[8, 100, 9], swap(8, 100, 9))],
    );
    check(module, "rotate3", &[(&[1], 123), (&[2], 231), (&[3], 312), (&[4], 123)]);
}

#[test]
fn loops_as_the_blocks_are_laid_out() {
    // The shapes the order of the blocks is changed for: a test above its body and one below,
    // two ways out, a loop in a loop, a ring entered in two places, a switch, and ways that
    // only moved a value to where they meet.
    let module = &loops::LOOPS.replace("i64", "i32");
    check(module, "sum", &[(&[0], 0), (&[1], 0), (&[2], 1), (&[10], 45), (&[1000], 499_500)]);
    check(module, "count", &[(&[0], 0), (&[1], 0), (&[10], 45)]);
    check(module, "past", &[(&[0], 0), (&[1], 0), (&[10], 9)]);
    let none = u32::MAX;
    check(module, "first", &[(&[0, 5], none), (&[3, 50], none), (&[10, 50], 8), (&[10, 0], 1), (&[1, 0], none)]);
    check(module, "grid", &[(&[0, 5], 0), (&[5, 0], 0), (&[1, 1], 0), (&[4, 5], 60), (&[10, 10], 2025), (&[2, 3], 3)]);
    let middle = |a: u32, n: u32| {
        let (mut i, mut s, mut at_x) = if a == 0 { (0u32, 0u32, true) } else { (100, 5, false) };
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
    let cases: Vec<([u32; 2], u32)> =
        [(0, 0), (0, 1), (0, 4), (0, 50), (1, 0), (1, 103), (1, 120)].into_iter().map(|(a, n)| ([a, n], middle(a, n))).collect();
    let cases: Vec<(&[u32], u32)> = cases.iter().map(|(args, result)| (&args[..], *result)).collect();
    check(module, "middle", &cases);
    check(module, "kinds", &[(&[0], 0), (&[1], 1), (&[4], 1111), (&[6], 1122), (&[40], 11_110)]);
    check(module, "either", &[(&[1, 5], 3), (&[5, 1], 3), (&[2, 9], 6), (&[9, 2], 6), (&[4, 4], 12)]);
    check(module, "pick", &[(&[1, 5], 9), (&[5, 1], 6), (&[3, 3], 6)]);
}

#[test]
fn recursion_keeps_values_across_calls() {
    let module = "
define i32 @fact(i32 %n) {
entry:
  %small = icmp ult i32 %n, 2
  br i1 %small, label %one, label %more
one:
  ret i32 1
more:
  %m = add i32 %n, -1
  %rest = call i32 @fact(i32 %m)
  %r = mul i32 %rest, %n
  ret i32 %r
}

define i32 @fib(i32 %n) {
entry:
  %small = icmp slt i32 %n, 2
  br i1 %small, label %base, label %rec
base:
  ret i32 %n
rec:
  %a = add i32 %n, -1
  %x = call i32 @fib(i32 %a)
  %b = add i32 %n, -2
  %y = call i32 @fib(i32 %b)
  %r = add i32 %x, %y
  ret i32 %r
}

define i32 @ackermann(i32 %m, i32 %n) {
entry:
  %m0 = icmp eq i32 %m, 0
  br i1 %m0, label %first, label %other
first:
  %n1 = add i32 %n, 1
  ret i32 %n1
other:
  %n0 = icmp eq i32 %n, 0
  %mm = add i32 %m, -1
  br i1 %n0, label %second, label %third
second:
  %r2 = tail call i32 @ackermann(i32 %mm, i32 1)
  ret i32 %r2
third:
  %nn = add i32 %n, -1
  %inner = call i32 @ackermann(i32 %m, i32 %nn)
  %r3 = tail call i32 @ackermann(i32 %mm, i32 %inner)
  ret i32 %r3
}";
    check(module, "fact", &[(&[0], 1), (&[1], 1), (&[5], 120), (&[12], 479_001_600), (&[13], 1_932_053_504)]);
    check(module, "fib", &[(&[0], 0), (&[1], 1), (&[10], 55), (&[15], 610)]);
    check(module, "ackermann", &[(&[0, 5], 6), (&[1, 3], 5), (&[2, 3], 9)]);
}

#[test]
fn more_arguments_than_registers() {
    // The fifth argument on is on the stack; a 64-bit argument takes two registers or, where
    // fewer than two are left, the stack.
    let module = "
define i32 @weigh(i32 %a, i32 %b, i32 %c, i32 %d, i32 %e, i32 %f, i32 %g, i32 %h) {
entry:
  %b2 = mul i32 %b, 2
  %c3 = mul i32 %c, 3
  %d4 = mul i32 %d, 4
  %e5 = mul i32 %e, 5
  %f6 = mul i32 %f, 6
  %g7 = mul i32 %g, 7
  %h8 = mul i32 %h, 8
  %s1 = add i32 %a, %b2
  %s2 = add i32 %s1, %c3
  %s3 = add i32 %s2, %d4
  %s4 = add i32 %s3, %e5
  %s5 = add i32 %s4, %f6
  %s6 = add i32 %s5, %g7
  %s7 = add i32 %s6, %h8
  ret i32 %s7
}

define i32 @mixed(i32 %a, i64 %w, i32 %b, i64 %x, i64 %y, i8 signext %z) {
entry:
  %s = add i64 %w, %x
  %t = sub i64 %s, %y
  %hi = lshr i64 %t, 32
  %lo = trunc i64 %t to i32
  %h = trunc i64 %hi to i32
  %m = xor i32 %lo, %h
  %zz = sext i8 %z to i32
  %n = add i32 %m, %a
  %o = mul i32 %n, %zz
  %r = sub i32 %o, %b
  ret i32 %r
}

define i32 @spread(i32 %x, i32 %y) {
entry:
  %x1 = add i32 %x, 1
  %x2 = add i32 %x, 2
  %x3 = add i32 %x, 3
  %x4 = add i32 %x, 4
  %x5 = add i32 %x, 5
  %x6 = add i32 %x, 6
  %x7 = add i32 %x, 7
  %first = call i32 @weigh(i32 %x, i32 %x1, i32 %x2, i32 %x3, i32 %x4, i32 %x5, i32 %x6, i32 %x7)
  %w = zext i32 %y to i64
  %wide = mul i64 %w, 4294967297
  %other = add i64 %wide, 99
  %last = trunc i32 %y to i8
  %second = call i32 @mixed(i32 %first, i64 %wide, i32 %x, i64 %other, i64 5, i8 signext %last)
  %r = add i32 %first, %second
  ret i32 %r
}";
    let weigh = |x: u32| (0..8u32).fold(0u32, |sum, n| sum.wrapping_add(x.wrapping_add(n).wrapping_mul(n + 1)));
    let spread = |x: u32, y: u32| {
        let first = weigh(x);
        let wide = u64::from(y).wrapping_mul(4_294_967_297);
        let t = wide.wrapping_add(wide.wrapping_add(99)).wrapping_sub(5);
        let m = (t as u32) ^ ((t >> 32) as u32);
        let second = m.wrapping_add(first).wrapping_mul(y as u8 as i8 as i32 as u32).wrapping_sub(x);
        first.wrapping_add(second)
    };
    check(
        module,
        "spread",
        &[
            (&[0, 0], spread(0, 0)),
            (&[5, 3], spread(5, 3)),
            (&[1000, 0xff], spread(1000, 0xff)),
            (&[7, 0x8000_0081], spread(7, 0x8000_0081)),
        ],
    );
}

#[test]
fn sixty_four_bits() {
    let module = "
define i64 @join(i32 %lo, i32 %hi) {
entry:
  %l = zext i32 %lo to i64
  %h = zext i32 %hi to i64
  %s = shl nuw i64 %h, 32
  %r = or i64 %s, %l
  ret i64 %r
}

define i64 @wide(i32 %alo, i32 %ahi, i32 %blo, i32 %bhi) {
entry:
  %a = call i64 @join(i32 %alo, i32 %ahi)
  %b = call i64 @join(i32 %blo, i32 %bhi)
  %sum = add i64 %a, %b
  %diff = sub i64 %a, %b
  %prod = mul i64 %sum, %diff
  %s1 = shl i64 %prod, 7
  %s2 = lshr i64 %prod, 13
  %s3 = ashr i64 %diff, 40
  %s4 = shl i64 %a, 36
  %s5 = lshr i64 %b, 32
  %s6 = ashr i64 %a, 3
  %x1 = xor i64 %s1, %s2
  %x2 = add i64 %x1, %s3
  %x3 = xor i64 %x2, %s4
  %x4 = sub i64 %x3, %s5
  %x5 = and i64 %x4, -1095216660481
  %x6 = or i64 %x5, %s6
  %lt = icmp slt i64 %a, %b
  %ult = icmp ult i64 %a, %b
  %eq = icmp eq i64 %sum, %diff
  %ge = icmp sge i64 %diff, 1000
  %p1 = select i1 %lt, i64 1, i64 0
  %p2 = select i1 %ult, i64 2, i64 0
  %p3 = select i1 %eq, i64 4, i64 0
  %p4 = select i1 %ge, i64 8, i64 0
  %q1 = or i64 %p1, %p2
  %q2 = or i64 %p3, %p4
  %q3 = or i64 %q1, %q2
  %q4 = shl i64 %q3, 60
  %r = xor i64 %x6, %q4
  ret i64 %r
}

define i64 @signed_product(i32 %a, i32 %b) {
entry:
  %x = sext i32 %a to i64
  %y = sext i32 %b to i64
  %p = mul nsw i64 %x, %y
  ret i64 %p
}

define i64 @sum_to(i32 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i1, %loop ]
  %acc = phi i64 [ 0, %entry ], [ %acc1, %loop ]
  %sq = mul i64 %i, 1000000007
  %acc1 = add i64 %acc, %sq
  %i1 = add i64 %i, 1
  %lim = zext i32 %n to i64
  %go = icmp ult i64 %i1, %lim
  br i1 %go, label %loop, label %out
out:
  ret i64 %acc1
}";
    let wide = |a: u64, b: u64| {
        let (sum, diff) = (a.wrapping_add(b), a.wrapping_sub(b));
        let prod = sum.wrapping_mul(diff);
        let x2 = ((prod << 7) ^ (prod >> 13)).wrapping_add((diff as i64 >> 40) as u64);
        let x4 = (x2 ^ (a << 36)).wrapping_sub(b >> 32);
        let x6 = (x4 & 0xffff_ff00_ffff_ffff) | ((a as i64 >> 3) as u64);
        let flags =
            u64::from((a as i64) < (b as i64)) | u64::from(a < b) << 1 | u64::from(sum == diff) << 2 | u64::from(diff as i64 >= 1000) << 3;
        x6 ^ (flags << 60)
    };
    let inputs: [(u64, u64); 6] = [
        (0, 0),
        (1, 2),
        (0xffff_ffff, 1),
        (0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210),
        (0x8000_0000_0000_0000, 0x7fff_ffff_ffff_ffff),
        (0x1_0000_0000, 0xffff_ffff),
    ];
    let expected: Vec<([u32; 4], u64)> =
        inputs.iter().map(|&(a, b)| ([a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32], wide(a, b))).collect();
    let cases: Vec<(&[u32], u64)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check_wide(module, "wide", &cases);
    let product = |a: i32, b: i32| (i64::from(a) * i64::from(b)) as u64;
    check_wide(
        module,
        "signed_product",
        &[
            (&[3, 5], 15),
            (&[0xffff_fffd, 5], product(-3, 5)),
            (&[0x8000_0000, 0x8000_0000], product(i32::MIN, i32::MIN)),
            (&[0x7fff_ffff, 0xffff_ffff], product(i32::MAX, -1)),
        ],
    );
    let sum_to = |n: u64| (0..n.max(1)).fold(0u64, |acc, i| acc.wrapping_add(i.wrapping_mul(1_000_000_007)));
    check_wide(module, "sum_to", &[(&[1], sum_to(1)), (&[100], sum_to(100)), (&[3000], sum_to(3000))]);
}
