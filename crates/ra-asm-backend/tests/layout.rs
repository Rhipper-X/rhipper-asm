//! What the size of a function asks of the back end: more live values than registers, frames
//! past the reach of a short offset, branches past the reach of a short branch, and constants
//! whose pool has to stand inside straight code. The fixtures are written by the test, since
//! their point is their length.

mod support;

use std::fmt::Write;

use ra_asm_backend::SuperH;
use support::{TARGETS, assembly, check, check_on};

/// A chain of `count` steps on one value, as IR and as the same steps in Rust. The constants
/// are too wide for an instruction, so each is a word of a pool.
fn chain(ir: &mut String, prefix: &str, start: &str, count: u32, seed: u32) -> String {
    let mut last = start.to_owned();
    for step in 0..count {
        let constant = (step + seed).wrapping_mul(2_654_435_761) as i32;
        let name = format!("%{prefix}{step}");
        match step % 4 {
            0 => writeln!(ir, "  {name} = add i32 {last}, {constant}"),
            1 => writeln!(ir, "  {name} = xor i32 {last}, {constant}"),
            2 => writeln!(ir, "  {name} = mul i32 {last}, 5"),
            _ => {
                writeln!(ir, "  {name}s = lshr i32 {last}, 7").unwrap();
                writeln!(ir, "  {name} = xor i32 {last}, {name}s")
            }
        }
        .unwrap();
        last = name;
    }
    last
}

fn chained(mut value: u32, count: u32, seed: u32) -> u32 {
    for step in 0..count {
        let constant = (step + seed).wrapping_mul(2_654_435_761);
        value = match step % 4 {
            0 => value.wrapping_add(constant),
            1 => value ^ constant,
            2 => value.wrapping_mul(5),
            _ => value ^ (value >> 7),
        };
    }
    value
}

/// A function with a branch over `side` steps each way and a loop of `body` steps.
fn branchy(name: &str, side: u32, body: u32) -> String {
    let mut ir = format!(
        "define i32 @{name}(i32 %x, i32 %n) {{\nentry:\n  %bit = and i32 %x, 1\n  %odd = icmp ne i32 %bit, 0\n  br i1 %odd, label %left, label %right\nleft:\n"
    );
    let left = chain(&mut ir, "l", "%x", side, 1);
    ir.push_str("  br label %join\nright:\n");
    let right = chain(&mut ir, "r", "%x", side, 1000);
    writeln!(ir, "  br label %join\njoin:\n  %joined = phi i32 [ {left}, %left ], [ {right}, %right ]\n  br label %loop\nloop:").unwrap();
    ir.push_str("  %i = phi i32 [ 0, %join ], [ %i1, %loop ]\n  %v = phi i32 [ %joined, %join ], [ %vnext, %loop ]\n");
    let end = chain(&mut ir, "b", "%v", body, 77);
    writeln!(ir, "  %vnext = add i32 {end}, %i\n  %i1 = add i32 %i, 1\n  %more = icmp ult i32 %i1, %n\n  br i1 %more, label %loop, label %out\nout:\n  ret i32 %vnext\n}}").unwrap();
    ir
}

fn branched(x: u32, n: u32, side: u32, body: u32) -> u32 {
    let mut value = chained(x, side, if x & 1 == 1 { 1 } else { 1000 });
    for i in 0..n.max(1) {
        value = chained(value, body, 77).wrapping_add(i);
    }
    value
}

#[test]
fn branches_and_pools_in_long_functions() {
    // 40 steps stay in reach of a short branch; 300 need the branch turned round over a `bra`;
    // 3000 are past a `bra` too, and the jump goes through a register.
    for (side, body) in [(40, 40), (300, 300), (3000, 3000)] {
        let module = branchy("long", side, body);
        let expected: Vec<([u32; 2], u32)> =
            [(6u32, 1u32), (7, 1), (0x8000_0001, 3), (12, 4)].iter().map(|&(x, n)| ([x, n], branched(x, n, side, body))).collect();
        let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
        check(&module, "long", &cases);
    }
    let far = assembly(SuperH::Sh4, &[&branchy("long", 3000, 3000)]);
    assert!(far.contains("\tjmp\t@"), "a branch past the reach of `bra` jumps through a register");
    let near = assembly(SuperH::Sh4, &[&branchy("long", 40, 40)]);
    assert!(!near.contains("\tjmp\t@"));
}

#[test]
fn more_live_values_than_registers() {
    // Thirty values are alive across a call, which leaves seven registers their contents.
    let mut ir = String::from(
        "define i32 @next(i32 %a) {\nentry:\n  %r = add i32 %a, 1\n  ret i32 %r\n}\n\ndefine i32 @many(i32 %a, i32 %b) {\nentry:\n",
    );
    for i in 0..30 {
        writeln!(ir, "  %m{i} = mul i32 %a, {}\n  %s{i} = add i32 %m{i}, %b\n  %v{i} = xor i32 %s{i}, {i}", i + 1).unwrap();
    }
    ir.push_str("  %c = call i32 @next(i32 %a)\n  %d = call i32 @next(i32 %c)\n  %t0 = add i32 %c, %d\n");
    for i in 0..30 {
        writeln!(ir, "  %p{i} = mul i32 %v{i}, {}\n  %t{} = add i32 %t{i}, %p{i}", i + 3, i + 1).unwrap();
    }
    ir.push_str("  ret i32 %t30\n}\n");
    let many = |a: u32, b: u32| {
        (0..30u32).fold(a.wrapping_add(1).wrapping_add(a.wrapping_add(2)), |sum, i| {
            sum.wrapping_add((a.wrapping_mul(i + 1).wrapping_add(b) ^ i).wrapping_mul(i + 3))
        })
    };
    check(&ir, "many", &[(&[1, 2], many(1, 2)), (&[0xdead_beef, 0x1234_5678], many(0xdead_beef, 0x1234_5678))]);
}

const FRAMES: &str = "
define i32 @next(i32 %a) {
entry:
  %r = add i32 %a, 1
  ret i32 %r
}

define i32 @frame(i32 %n) {
entry:
  %big = alloca [300 x i32], align 4
  %small = alloca [40 x i8], align 1
  %wide = alloca i64, align 8
  %last = getelementptr inbounds [40 x i8], ptr %small, i32 0, i32 39
  %nb = trunc i32 %n to i8
  store i8 %nb, ptr %last, align 1
  %w = zext i32 %n to i64
  %sq = mul i64 %w, %w
  store i64 %sq, ptr %wide, align 8
  br label %fill
fill:
  %i = phi i32 [ 0, %entry ], [ %i1, %fill ]
  %v = mul i32 %i, %n
  %slot = getelementptr inbounds [300 x i32], ptr %big, i32 0, i32 %i
  store i32 %v, ptr %slot, align 4
  %i1 = add i32 %i, 1
  %more = icmp ult i32 %i1, 300
  br i1 %more, label %fill, label %middle
middle:
  %c = call i32 @next(i32 %n)
  br label %sum
sum:
  %j = phi i32 [ 0, %middle ], [ %j1, %sum ]
  %acc = phi i32 [ %c, %middle ], [ %acc1, %sum ]
  %from = getelementptr inbounds [300 x i32], ptr %big, i32 0, i32 %j
  %x = load i32, ptr %from, align 4
  %acc1 = add i32 %acc, %x
  %j1 = add i32 %j, 1
  %go = icmp ult i32 %j1, 300
  br i1 %go, label %sum, label %out
out:
  %b = load i8, ptr %last, align 1
  %bz = zext i8 %b to i32
  %q = load i64, ptr %wide, align 8
  %qs = lshr i64 %q, 32
  %qh = trunc i64 %qs to i32
  %ql = trunc i64 %q to i32
  %fixed = getelementptr inbounds [300 x i32], ptr %big, i32 0, i32 299
  %y = load i32, ptr %fixed, align 4
  %r1 = add i32 %acc1, %bz
  %r2 = xor i32 %r1, %qh
  %r3 = add i32 %r2, %ql
  %r4 = add i32 %r3, %y
  ret i32 %r4
}

define i32 @op_add(i32 %a, i32 %b) {
entry:
  %r = add i32 %a, %b
  ret i32 %r
}

define i32 @op_sub(i32 %a, i32 %b) {
entry:
  %r = sub i32 %a, %b
  ret i32 %r
}

define internal i32 @op_mul(i32 %a, i32 %b) {
entry:
  %r = mul i32 %a, %b
  ret i32 %r
}

@ops = constant [3 x ptr] [ptr @op_add, ptr @op_sub, ptr @op_mul], align 4

define i32 @apply(i32 %k, i32 %a, i32 %b) {
entry:
  %slot = getelementptr inbounds [3 x ptr], ptr @ops, i32 0, i32 %k
  %f = load ptr, ptr %slot, align 4
  %r = call i32 %f(i32 %a, i32 %b)
  %again = tail call i32 %f(i32 %r, i32 %k)
  ret i32 %again
}
";

#[test]
fn a_frame_past_the_short_offsets() {
    let frame = |n: u32| {
        let sum = (0..300u32).fold(n.wrapping_add(1), |sum, i| sum.wrapping_add(i.wrapping_mul(n)));
        let square = u64::from(n) * u64::from(n);
        ((sum.wrapping_add(n & 0xff)) ^ (square >> 32) as u32).wrapping_add(square as u32).wrapping_add(299u32.wrapping_mul(n))
    };
    check(FRAMES, "frame", &[(&[1], frame(1)), (&[0x1234_5678], frame(0x1234_5678)), (&[0xffff_ffff], frame(0xffff_ffff))]);
}

#[test]
fn calls_through_a_pointer() {
    check(FRAMES, "apply", &[(&[0, 10, 3], 13), (&[1, 10, 3], 6), (&[2, 10, 3], 60), (&[1, 3, 10], (-8i32) as u32)]);
}

#[test]
#[should_panic(expected = "next")]
fn a_wrong_result_fails_the_check() {
    check_on(TARGETS[0], &[FRAMES], "next", &[(&[1], 3)]);
}
