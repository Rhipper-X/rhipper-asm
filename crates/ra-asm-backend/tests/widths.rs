//! Integers of widths C has no type for, which the optimizer makes of bit fields and of
//! narrowed arithmetic: up to 32 bits they are registers whose upper bits are widened where
//! they are read.

mod support;

use support::check;

#[test]
fn integers_of_odd_widths() {
    let module = "
define i32 @odd(i32 %x) {
entry:
  %t = trunc i32 %x to i7
  %a = add i7 %t, 100
  %s = sext i7 %a to i32
  %z = zext i7 %a to i32
  %c = icmp slt i7 %a, 5
  %cz = zext i1 %c to i32
  %h = lshr i7 %a, 2
  %hz = zext i7 %h to i32
  %w = trunc i32 %x to i24
  %wa = ashr i24 %w, 4
  %ws = sext i24 %wa to i32
  %m = mul i32 %s, 3
  %r1 = add i32 %m, %z
  %r2 = add i32 %r1, %cz
  %r3 = xor i32 %r2, %hz
  %r4 = add i32 %r3, %ws
  ret i32 %r4
}";
    let odd = |x: u32| {
        let a = x.wrapping_add(100) & 0x7f;
        let s = ((a << 25) as i32 >> 25) as u32;
        let ws = (((x << 8) as i32 >> 8) >> 4) as u32;
        ((s.wrapping_mul(3).wrapping_add(a).wrapping_add(u32::from((s as i32) < 5))) ^ (a >> 2)).wrapping_add(ws)
    };
    let inputs = [0u32, 1, 27, 28, 0x7f, 0x80, 0xffff_ffff, 0x0080_0000, 0x12ab_cdef];
    let expected: Vec<([u32; 1], u32)> = inputs.iter().map(|&x| ([x], odd(x))).collect();
    let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check(module, "odd", &cases);
}
