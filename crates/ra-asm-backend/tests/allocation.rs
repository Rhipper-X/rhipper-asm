//! What the allocator of registers gives, on both processors: the copies that are no
//! instruction when two values are never in a register at once, and the values that stay what
//! they are when there are more of them than registers, across calls and round loops.

#![allow(clippy::many_single_char_names, reason = "the names are those of the IR beside them")]

mod support;
#[path = "support/ppc64.rs"]
mod wide;

use std::fmt::Write;

const HEAD: &str = "target datalayout = \"E-m:e-Fi64-i64:64-n32:64-S128\"\n";

/// A function that holds twelve products at once, so that a call to it destroys every register
/// a call may destroy. `ty` is the type of its integers.
fn mix_ir(ty: &str) -> String {
    let mut s = format!("define {ty} @mix({ty} %x) {{\n");
    for n in 0..12 {
        let _ = writeln!(s, "  %m{n} = mul {ty} %x, {}", n + 3);
    }
    s += &format!("  %s0 = xor {ty} %m0, %x\n");
    for n in 1..12 {
        let _ = writeln!(s, "  %s{n} = {} {ty} %s{}, %m{n}", if n % 2 == 0 { "xor" } else { "add" }, n - 1);
    }
    s + &format!("  ret {ty} %s11\n}}\n")
}

fn mix(x: u64) -> u64 {
    (1..12u64).fold(x.wrapping_mul(3) ^ x, |s, n| {
        let m = x.wrapping_mul(n + 3);
        if n % 2 == 0 { s ^ m } else { s.wrapping_add(m) }
    })
}

fn mix32(x: u32) -> u32 {
    mix(u64::from(x)) as u32
}

/// The lines of the assembly that are the instruction `name`.
fn count(assembly: &str, name: &str) -> usize {
    assembly.lines().filter(|line| line.trim_start().split(['\t', ' ']).next() == Some(name)).count()
}

#[test]
fn a_value_that_comes_to_a_join_is_not_copied() {
    let m = format!(
        "{HEAD}define i64 @join(i64 %a, i64 %b) {{
entry:
  %c = icmp slt i64 %a, %b
  br i1 %c, label %l, label %r
l:
  %x = mul i64 %a, 3
  br label %j
r:
  %y = add i64 %b, 7
  br label %j
j:
  %p = phi i64 [ %x, %l ], [ %y, %r ]
  %s = xor i64 %p, %a
  ret i64 %s
}}
define i64 @fjoin(i64 %a, i64 %b) {{
entry:
  %f = sitofp i64 %a to double
  %g = sitofp i64 %b to double
  %c = icmp slt i64 %a, %b
  br i1 %c, label %l, label %r
l:
  %x = fmul double %f, %g
  br label %j
r:
  %y = fadd double %f, %g
  br label %j
j:
  %p = phi double [ %x, %l ], [ %y, %r ]
  %s = fsub double %p, %f
  %i = fptosi double %s to i64
  ret i64 %i
}}
"
    );
    let text = wide::assembly(&[&m]);
    assert_eq!(count(&text, "mr") + count(&text, "fmr"), 0, "{text}");
    wide::check(&m, "join", &[(&[2, 9], 6 ^ 2), (&[9, 2], 9 ^ 9), (&[5, 5], 12 ^ 5)]);
    wide::check(&m, "fjoin", &[(&[3, 9], 24), (&[9, 3], 3)]);
}

#[test]
fn what_a_loop_carries_stays_in_its_registers() {
    let m = format!(
        "{HEAD}define i64 @sum(i64 %n, ptr %p) {{
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i1, %loop ]
  %s = phi i64 [ 0, %entry ], [ %s1, %loop ]
  %v = mul i64 %i, %i
  %s1 = add i64 %s, %v
  %i1 = add i64 %i, 1
  %d = icmp eq i64 %i1, %n
  br i1 %d, label %out, label %loop
out:
  ret i64 %s1
}}
"
    );
    // The one copy is of the sum to where a result is, after the loop: the count is where
    // the result would be.
    let text = wide::assembly(&[&m]);
    assert!(count(&text, "mr") <= 1, "{text}");
    wide::check(&m, "sum", &[(&[1, 0], 0), (&[10, 0], 285)]);
}

#[test]
fn a_value_that_is_not_there_at_a_call_is_in_no_saved_register() {
    let m = format!(
        "{HEAD}{}define i64 @rare(i64 %a, i64 %b) {{
entry:
  %x = mul i64 %a, %b
  %c = icmp eq i64 %x, 0
  br i1 %c, label %call, label %out
call:
  %r = call i64 @mix(i64 %a)
  br label %out
out:
  %p = phi i64 [ %r, %call ], [ %x, %entry ]
  %s = add i64 %p, %b
  ret i64 %s
}}
",
        mix_ir("i64")
    );
    // Only `%b` is there across the call: the product is dead on the way that calls.
    let text = wide::assembly(&[&m]);
    let rare = &text[text.find(".L.rare:").expect("the function")..];
    let saved = rare.lines().filter(|line| line.starts_with("\tstd\t") && line.ends_with("(1)") && !line.starts_with("\tstd\t0,")).count();
    assert_eq!(saved, 1, "{rare}");
    wide::check(&m, "rare", &[(&[3, 5], 20), (&[0, 5], mix(0).wrapping_add(5)), (&[7, 0], mix(7))]);
}

#[test]
fn copies_in_a_ring_at_a_join() {
    let ring = |ty: &str| {
        format!(
            "{}define {ty} @turn({ty} %n, {ty} %x, {ty} %y, {ty} %z) {{
entry:
  br label %loop
loop:
  %i = phi {ty} [ 0, %entry ], [ %i1, %loop ]
  %a = phi {ty} [ %x, %entry ], [ %b, %loop ]
  %b = phi {ty} [ %y, %entry ], [ %c, %loop ]
  %c = phi {ty} [ %z, %entry ], [ %a, %loop ]
  %m = call {ty} @mix({ty} %a)
  %i1 = add {ty} %i, 1
  %d = icmp eq {ty} %i1, %n
  br i1 %d, label %out, label %loop
out:
  %p = mul {ty} %a, 3
  %q = add {ty} %p, %b
  %r = xor {ty} %q, %c
  %s = add {ty} %r, %m
  ret {ty} %s
}}
define {ty} @swap({ty} %n, {ty} %x, {ty} %y) {{
entry:
  br label %loop
loop:
  %i = phi {ty} [ 0, %entry ], [ %i1, %loop ]
  %a = phi {ty} [ %x, %entry ], [ %b, %loop ]
  %b = phi {ty} [ %y, %entry ], [ %a, %loop ]
  %i1 = add {ty} %i, 1
  %d = icmp eq {ty} %i1, %n
  br i1 %d, label %out, label %loop
out:
  %r = sub {ty} %a, %b
  ret {ty} %r
}}
",
            mix_ir(ty)
        )
    };
    let turn = |n: u64, x: u64, y: u64, z: u64| {
        let (a, b, c) = (1..n).fold((x, y, z), |(a, b, c), _| (b, c, a));
        ((a.wrapping_mul(3).wrapping_add(b)) ^ c).wrapping_add(mix(a))
    };
    let (x, y, z) = (0x1111_2222_3333_4444, 0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc);
    let m = format!("{HEAD}{}", ring("i64"));
    wide::check(&m, "turn", &[(&[1, x, y, z], turn(1, x, y, z)), (&[2, x, y, z], turn(2, x, y, z)), (&[6, x, y, z], turn(6, x, y, z))]);
    wide::check(&m, "swap", &[(&[1, 10, 3], 7), (&[2, 10, 3], (-7i64) as u64), (&[5, 10, 3], 7)]);
    let turn32 = |n: u32, x: u32, y: u32, z: u32| {
        let (a, b, c) = (1..n).fold((x, y, z), |(a, b, c), _| (b, c, a));
        ((a.wrapping_mul(3).wrapping_add(b)) ^ c).wrapping_add(mix32(a))
    };
    let (x, y, z) = (0x1111_2222, 0x5555_6666, 0x9999_aaaa);
    let m = ring("i32");
    support::check(
        &m,
        "turn",
        &[(&[1, x, y, z], turn32(1, x, y, z)), (&[2, x, y, z], turn32(2, x, y, z)), (&[6, x, y, z], turn32(6, x, y, z))],
    );
    support::check(&m, "swap", &[(&[1, 10, 3], 7), (&[2, 10, 3], (-7i32) as u32), (&[5, 10, 3], 7)]);
}

/// More values carried round a loop than there are registers a call keeps, with a call in the
/// loop: some are in the frame, and each is written there again every time round.
fn carried_ir(ty: &str, values: u32) -> String {
    let mut s = mix_ir(ty);
    let _ = writeln!(s, "define {ty} @carried({ty} %n) {{\nentry:\n  br label %loop\nloop:\n  %i = phi {ty} [ 0, %entry ], [ %i1, %loop ]");
    for k in 0..values {
        let _ = writeln!(s, "  %a{k} = phi {ty} [ {k}, %entry ], [ %b{k}, %loop ]");
    }
    let _ = writeln!(s, "  %c = call {ty} @mix({ty} %i)");
    for k in 0..values {
        let _ = writeln!(s, "  %t{k} = mul {ty} %a{k}, 3\n  %b{k} = add {ty} %t{k}, %c");
    }
    let _ = writeln!(s, "  %i1 = add {ty} %i, 1\n  %d = icmp eq {ty} %i1, %n\n  br i1 %d, label %out, label %loop\nout:");
    let _ = writeln!(s, "  %r0 = add {ty} %b0, 0");
    for k in 1..values {
        let _ = writeln!(s, "  %r{k} = sub {ty} %b{k}, %r{}", k - 1);
    }
    let _ = writeln!(s, "  ret {ty} %r{}\n}}", values - 1);
    s
}

fn carried(n: u64, values: u64) -> u64 {
    let mut a: Vec<u64> = (0..values).collect();
    for i in 0..n {
        let c = mix(i);
        a.iter_mut().for_each(|a| *a = a.wrapping_mul(3).wrapping_add(c));
    }
    a[1..].iter().fold(a[0], |r, &b| b.wrapping_sub(r))
}

#[test]
fn more_values_round_a_loop_than_a_call_keeps() {
    let m = format!("{HEAD}{}", carried_ir("i64", 24));
    wide::check(&m, "carried", &[(&[1], carried(1, 24)), (&[2], carried(2, 24)), (&[9], carried(9, 24))]);
    let m = carried_ir("i32", 12);
    support::check(&m, "carried", &[(&[1], carried(1, 12) as u32), (&[2], carried(2, 12) as u32), (&[9], carried(9, 12) as u32)]);
}

#[test]
fn values_on_some_ways_through_a_loop_and_not_on_others() {
    let walk_ir = |ty: &str| {
        format!(
            "{}define {ty} @walk({ty} %n, {ty} %k) {{
entry:
  br label %loop
loop:
  %v = phi {ty} [ %n, %entry ], [ %w, %next ]
  %steps = phi {ty} [ 0, %entry ], [ %s1, %next ]
  %acc = phi {ty} [ %k, %entry ], [ %acc1, %next ]
  %low = and {ty} %v, 1
  %t = icmp eq {ty} %low, 0
  br i1 %t, label %even, label %odd
even:
  %h = lshr {ty} %v, 1
  br label %next
odd:
  %m = call {ty} @mix({ty} %v)
  %m3 = mul {ty} %v, 3
  %o = add {ty} %m3, 1
  %am = xor {ty} %acc, %m
  br label %next
next:
  %w = phi {ty} [ %h, %even ], [ %o, %odd ]
  %acc1 = phi {ty} [ %acc, %even ], [ %am, %odd ]
  %s1 = add {ty} %steps, 1
  %done = icmp eq {ty} %w, 1
  br i1 %done, label %out, label %loop
out:
  %r = add {ty} %acc1, %s1
  ret {ty} %r
}}
",
            mix_ir(ty)
        )
    };
    let walk = |n: u64, k: u64| {
        let (mut v, mut steps, mut acc) = (n, 0u64, k);
        loop {
            if v & 1 == 0 {
                v >>= 1;
            } else {
                acc ^= mix(v);
                v = 3 * v + 1;
            }
            steps += 1;
            if v == 1 {
                return acc.wrapping_add(steps);
            }
        }
    };
    let m = format!("{HEAD}{}", walk_ir("i64"));
    wide::check(&m, "walk", &[(&[2, 5], walk(2, 5)), (&[27, 0x1234_5678_9abc], walk(27, 0x1234_5678_9abc)), (&[97, 1], walk(97, 1))]);
    let m = walk_ir("i32");
    support::check(
        &m,
        "walk",
        &[(&[2, 5], walk(2, 5) as u32), (&[27, 0x1234_5678], walk(27, 0x1234_5678) as u32), (&[97, 1], walk(97, 1) as u32)],
    );
}

#[test]
fn arguments_that_change_places_and_values_across_two_calls() {
    let m = format!(
        "{HEAD}define i64 @four(i64 %a, i64 %b, i64 %c, i64 %d) {{
  %x = mul i64 %b, 3
  %y = mul i64 %c, 5
  %z = mul i64 %d, 7
  %s = add i64 %a, %x
  %t = add i64 %s, %y
  %u = add i64 %t, %z
  ret i64 %u
}}
define i64 @back(i64 %a, i64 %b, i64 %c, i64 %d) {{
  %r = call i64 @four(i64 %d, i64 %c, i64 %b, i64 %a)
  %s = call i64 @four(i64 %b, i64 %a, i64 %r, i64 %c)
  %t = add i64 %r, %s
  %u = xor i64 %t, %d
  ret i64 %u
}}
"
    );
    let four =
        |a: u64, b: u64, c: u64, d: u64| a.wrapping_add(b.wrapping_mul(3)).wrapping_add(c.wrapping_mul(5)).wrapping_add(d.wrapping_mul(7));
    let back = |a: u64, b: u64, c: u64, d: u64| {
        let r = four(d, c, b, a);
        r.wrapping_add(four(b, a, r, c)) ^ d
    };
    wide::check(&m, "back", &[(&[1, 2, 3, 4], back(1, 2, 3, 4)), (&[u64::MAX, 1 << 40, 77, 0xabcd], back(u64::MAX, 1 << 40, 77, 0xabcd))]);
}

#[test]
fn more_doubles_at_once_than_registers_across_a_call() {
    let mut m = format!("{HEAD}define double @fmix(double %x) {{\n");
    for n in 0..14 {
        let _ = writeln!(m, "  %m{n} = fmul double %x, {}.0", n + 2);
    }
    m += "  %s0 = fadd double %m0, %x\n";
    for n in 1..14 {
        let _ = writeln!(m, "  %s{n} = fadd double %s{}, %m{n}", n - 1);
    }
    m += "  ret double %s13\n}\ndefine i64 @doubles(i64 %a) {\n  %f = sitofp i64 %a to double\n";
    for n in 0..40 {
        let _ = writeln!(m, "  %d{n} = fmul double %f, {}.0", n + 1);
    }
    m += "  %c = call double @fmix(double %f)\n  %s0 = fsub double %c, %d0\n";
    for n in 1..40 {
        let _ = writeln!(m, "  %s{n} = {} double %s{}, %d{n}", if n % 3 == 0 { "fsub" } else { "fadd" }, n - 1);
    }
    m += "  %r = fptosi double %s39 to i64\n  ret i64 %r\n}\n";
    let doubles = |a: i64| {
        let f = a as f64;
        let c = (0..14).fold(f, |s, n| s + f * f64::from(n + 2));
        (0..40).fold(c, |s, n| if n % 3 == 0 { s - f * f64::from(n + 1) } else { s + f * f64::from(n + 1) }) as i64 as u64
    };
    wide::check(&m, "doubles", &[(&[1], doubles(1)), (&[1000], doubles(1000)), (&[(-37i64) as u64], doubles(-37))]);
}

/// A copy whose source is read after it: the two are one register while they are the same
/// value, and two where the source is written again while the copy is still to be read.
#[test]
fn a_copy_and_its_source_are_one_register_only_while_they_are_the_same() {
    let before_ir = |ty: &str| {
        format!(
            "define {ty} @before({ty} %n, {ty} %x) {{
entry:
  br label %loop
loop:
  %i = phi {ty} [ 0, %entry ], [ %i1, %loop ]
  %a = phi {ty} [ %x, %entry ], [ %a1, %loop ]
  %was = phi {ty} [ 7, %entry ], [ %a, %loop ]
  %t = mul {ty} %a, 5
  %a1 = add {ty} %t, %was
  %i1 = add {ty} %i, 1
  %d = icmp eq {ty} %i1, %n
  br i1 %d, label %out, label %loop
out:
  %p = mul {ty} %was, 1000
  %q = add {ty} %p, %a1
  %r = xor {ty} %q, %a
  ret {ty} %r
}}
define {ty} @after({ty} %n, {ty} %x) {{
entry:
  br label %loop
loop:
  %i = phi {ty} [ 0, %entry ], [ %i1, %loop ]
  %s = phi {ty} [ %x, %entry ], [ %s1, %loop ]
  %v = mul {ty} %i, %i
  %s1 = add {ty} %s, %v
  %i1 = add {ty} %i, 1
  %d = icmp eq {ty} %i1, %n
  br i1 %d, label %out, label %loop
out:
  %r = mul {ty} %s1, 3
  ret {ty} %r
}}
"
        )
    };
    let before = |n: u64, x: u64| {
        let (mut a, mut was, mut next) = (x, 7u64, 0u64);
        for i in 0..n {
            next = a.wrapping_mul(5).wrapping_add(was);
            if i + 1 < n {
                (was, a) = (a, next);
            }
        }
        was.wrapping_mul(1000).wrapping_add(next) ^ a
    };
    let after = |n: u64, x: u64| (0..n).fold(x, |s, i| s.wrapping_add(i * i)).wrapping_mul(3);
    let m = format!("{HEAD}{}", before_ir("i64"));
    wide::check(&m, "before", &[(&[1, 3], before(1, 3)), (&[2, 3], before(2, 3)), (&[9, 0x1234_5678_9abc], before(9, 0x1234_5678_9abc))]);
    wide::check(&m, "after", &[(&[1, 3], after(1, 3)), (&[10, 4], after(10, 4))]);
    let text = wide::assembly(&[&m]);
    let text = &text[text.find(".L.after:").expect("the function")..];
    assert_eq!(count(text, "mr"), 0, "{text}");
    let m = before_ir("i32");
    support::check(
        &m,
        "before",
        &[(&[1, 3], before(1, 3) as u32), (&[2, 3], before(2, 3) as u32), (&[9, 0x1234_5678], before(9, 0x1234_5678) as u32)],
    );
    support::check(&m, "after", &[(&[1, 3], after(1, 3) as u32), (&[10, 4], after(10, 4) as u32)]);
}

/// A function that makes a value by `made`, keeps twenty sums across a call that are each read
/// twice after it, and ends by `last`, which makes `%r` of the last of them, `%u19`, and of what
/// `made` made: that value is read least for how long it lives, so it is the one in the frame.
fn crowded_ir(name: &str, made: &str, last: &str) -> String {
    let mut s = format!("define i64 @{name}(i64 %x, i64 %y) {{\n{made}");
    for n in 0..20 {
        let _ = writeln!(s, "  %v{n} = add i64 %x, {}", n + 1);
    }
    s += "  %k = call i64 @mix(i64 %y)\n  %t0 = add i64 %k, %v0\n";
    for n in 1..20 {
        let _ = writeln!(s, "  %t{n} = add i64 %t{}, %v{n}", n - 1);
    }
    s += "  %u0 = xor i64 %t19, %v0\n";
    for n in 1..20 {
        let _ = writeln!(s, "  %u{n} = xor i64 %u{}, %v{n}", n - 1);
    }
    s + last + "  ret i64 %r\n}\n"
}

/// What `%u19` of [`crowded_ir`] is.
fn crowded(x: u64, y: u64) -> u64 {
    let sum = (1..=20u64).fold(mix(y), |sum, n| sum.wrapping_add(x.wrapping_add(n)));
    (1..=20u64).fold(sum, |all, n| all ^ x.wrapping_add(n))
}

#[test]
fn a_value_written_before_its_instruction_has_read_is_kept_in_the_frame_too() {
    let wide = "  %a = zext i64 %x to i128\n  %b = zext i64 %y to i128\n";
    let m = format!(
        "{HEAD}{}{}{}{}",
        mix_ir("i64"),
        crowded_ir(
            "flag",
            "  %a = sitofp i64 %x to double\n  %b = sitofp i64 %y to double\n  %c = fcmp ogt double %a, %b\n  %w = zext i1 %c to i64\n",
            "  %h = shl i64 %w, 40\n  %r = add i64 %u19, %h\n"
        ),
        crowded_ir(
            "high",
            &format!("{wide}  %p = mul i128 %a, %b\n  %h = lshr i128 %p, 64\n  %w = trunc i128 %h to i64\n"),
            "  %r = add i64 %u19, %w\n"
        ),
        crowded_ir(
            "low",
            &format!("{wide}  %s = add i128 %a, %b\n  %w = trunc i128 %s to i64\n  %h = lshr i128 %s, 64\n  %c = trunc i128 %h to i64\n"),
            "  %q = add i64 %u19, %w\n  %r = xor i64 %q, %c\n"
        ),
    );
    let flag = |x: u64, y: u64| crowded(x, y).wrapping_add(u64::from(x as i64 > y as i64) << 40);
    let high = |x: u64, y: u64| crowded(x, y).wrapping_add(((u128::from(x) * u128::from(y)) >> 64) as u64);
    let low = |x: u64, y: u64| crowded(x, y).wrapping_add(x.wrapping_add(y)) ^ u64::from(x.checked_add(y).is_none());
    let (big, other) = (0xfedc_ba98_7654_3210, 0x8000_0000_0000_0003);
    wide::check(&m, "flag", &[(&[9, 2], flag(9, 2)), (&[2, 9], flag(2, 9)), (&[5, 5], flag(5, 5))]);
    wide::check(&m, "high", &[(&[big, other], high(big, other)), (&[3, 4], high(3, 4))]);
    wide::check(&m, "low", &[(&[big, other], low(big, other)), (&[3, 4], low(3, 4))]);
}
