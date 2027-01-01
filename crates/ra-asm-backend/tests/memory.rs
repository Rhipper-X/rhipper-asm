//! Data: globals of every kind the reader takes, structs and arrays in memory and on the
//! stack, a switch, a string routine, and the runtime's helpers for division and shifts.

mod support;

use ra_asm_backend::RUNTIME;
use support::{TARGETS, check, check_on, check_wide_on};

const DATA: &str = r#"
%struct.item = type { i8, i16, i32, i64, ptr }
%struct.pair = type { i32, i64 }

@name = private unnamed_addr constant [6 x i8] c"hello\00", align 1
@items = global [3 x %struct.item] [
  %struct.item { i8 1, i16 -2, i32 300000, i64 -4000000000000, ptr @name },
  %struct.item { i8 -5, i16 1000, i32 -7, i64 1311768467463790320, ptr getelementptr inbounds ([6 x i8], ptr @name, i32 0, i32 1) },
  %struct.item zeroinitializer], align 4
@counter = internal global i32 0, align 4
@table = constant [5 x i32] [i32 10, i32 20, i32 30, i32 40, i32 50], align 4
@words = global [4 x i16] [i16 1, i16 -1, i16 258, i16 -32768], align 2
@ptrs = constant [2 x ptr] [ptr getelementptr inbounds ([5 x i32], ptr @table, i32 0, i32 2), ptr @counter], align 4
@packed = global <{ i8, i32, i16 }> <{ i8 7, i32 305419896, i16 -2 }>, align 1
@scratch = global [8 x i64] zeroinitializer, align 8

define i32 @sum_items() {
entry:
  br label %loop
loop:
  %i = phi i32 [ 0, %entry ], [ %next, %merge ]
  %acc = phi i32 [ 0, %entry ], [ %acc5, %merge ]
  %p8 = getelementptr inbounds [3 x %struct.item], ptr @items, i32 0, i32 %i, i32 0
  %p16 = getelementptr inbounds [3 x %struct.item], ptr @items, i32 0, i32 %i, i32 1
  %p32 = getelementptr inbounds [3 x %struct.item], ptr @items, i32 0, i32 %i, i32 2
  %p64 = getelementptr inbounds [3 x %struct.item], ptr @items, i32 0, i32 %i, i32 3
  %pp = getelementptr inbounds [3 x %struct.item], ptr @items, i32 0, i32 %i, i32 4
  %b = load i8, ptr %p8, align 4
  %h = load i16, ptr %p16, align 2
  %w = load i32, ptr %p32, align 4
  %q = load i64, ptr %p64, align 4
  %s = load ptr, ptr %pp, align 4
  %bs = sext i8 %b to i32
  %hs = sext i16 %h to i32
  %qlo = trunc i64 %q to i32
  %qshift = lshr i64 %q, 32
  %qhi = trunc i64 %qshift to i32
  %qx = xor i32 %qlo, %qhi
  %null = icmp eq ptr %s, null
  br i1 %null, label %merge, label %deref
deref:
  %c = load i8, ptr %s, align 1
  %cz = zext i8 %c to i32
  br label %merge
merge:
  %ch = phi i32 [ 0, %loop ], [ %cz, %deref ]
  %acc1 = add i32 %acc, %bs
  %acc2 = add i32 %acc1, %hs
  %acc3 = add i32 %acc2, %w
  %acc4 = add i32 %acc3, %qx
  %acc5 = add i32 %acc4, %ch
  %next = add i32 %i, 1
  %more = icmp ult i32 %next, 3
  br i1 %more, label %loop, label %done
done:
  ret i32 %acc5
}

define i32 @bump(i32 %by) {
entry:
  %old = load i32, ptr @counter, align 4
  %new = add i32 %old, %by
  store i32 %new, ptr @counter, align 4
  ret i32 %new
}

define i32 @through_pointers(i32 %x) {
entry:
  %p = load ptr, ptr @ptrs, align 4
  %v = load i32, ptr %p, align 4
  %q = load ptr, ptr getelementptr inbounds ([2 x ptr], ptr @ptrs, i32 0, i32 1), align 4
  %c = load i32, ptr %q, align 4
  %after = getelementptr inbounds i32, ptr %p, i32 %x
  %w = load i32, ptr %after, align 4
  %h = load i16, ptr getelementptr inbounds ([4 x i16], ptr @words, i32 0, i32 3), align 2
  %hz = zext i16 %h to i32
  %g = load i16, ptr getelementptr inbounds ([4 x i16], ptr @words, i32 0, i32 1), align 2
  %gs = sext i16 %g to i32
  %t1 = add i32 %v, %c
  %t2 = mul i32 %t1, %w
  %t3 = add i32 %t2, %hz
  %t4 = add i32 %t3, %gs
  ret i32 %t4
}

define i32 @fill_and_sum(i32 %n) {
entry:
  %a = alloca [16 x i32], align 4
  %bytes = alloca [16 x i8], align 1
  %halves = alloca [16 x i16], align 2
  br label %fill
fill:
  %i = phi i32 [ 0, %entry ], [ %i1, %fill ]
  %sq = mul i32 %i, %i
  %v = add i32 %sq, %n
  %slot = getelementptr inbounds [16 x i32], ptr %a, i32 0, i32 %i
  store i32 %v, ptr %slot, align 4
  %vb = trunc i32 %v to i8
  %bslot = getelementptr inbounds [16 x i8], ptr %bytes, i32 0, i32 %i
  store i8 %vb, ptr %bslot, align 1
  %vh = trunc i32 %v to i16
  %hslot = getelementptr inbounds [16 x i16], ptr %halves, i32 0, i32 %i
  store i16 %vh, ptr %hslot, align 2
  %i1 = add i32 %i, 1
  %more = icmp ult i32 %i1, 16
  br i1 %more, label %fill, label %sum
sum:
  %j = phi i32 [ 15, %fill ], [ %j1, %sum ]
  %acc = phi i32 [ 0, %fill ], [ %acc3, %sum ]
  %rslot = getelementptr inbounds [16 x i32], ptr %a, i32 0, i32 %j
  %r = load i32, ptr %rslot, align 4
  %rb = getelementptr inbounds [16 x i8], ptr %bytes, i32 0, i32 %j
  %b = load i8, ptr %rb, align 1
  %bz = zext i8 %b to i32
  %rh = getelementptr inbounds [16 x i16], ptr %halves, i32 0, i32 %j
  %h = load i16, ptr %rh, align 2
  %hs = sext i16 %h to i32
  %rot = shl i32 %acc, 1
  %acc1 = add i32 %rot, %r
  %acc2 = xor i32 %acc1, %bz
  %acc3 = sub i32 %acc2, %hs
  %j1 = add i32 %j, -1
  %go = icmp sge i32 %j1, 0
  br i1 %go, label %sum, label %out
out:
  ret i32 %acc3
}

define void @make(ptr sret(%struct.pair) align 4 %out, i32 %a) {
entry:
  store i32 %a, ptr %out, align 4
  %w = sext i32 %a to i64
  %sq = mul i64 %w, %w
  %second = getelementptr inbounds %struct.pair, ptr %out, i32 0, i32 1
  store i64 %sq, ptr %second, align 4
  ret void
}

define i64 @made(i32 %a) {
entry:
  %pair = alloca %struct.pair, align 4
  call void @make(ptr sret(%struct.pair) align 4 %pair, i32 %a)
  %first = load i32, ptr %pair, align 4
  %second = getelementptr inbounds %struct.pair, ptr %pair, i32 0, i32 1
  %sq = load i64, ptr %second, align 4
  %f = zext i32 %first to i64
  %r = add i64 %sq, %f
  ret i64 %r
}

define i32 @unaligned() {
entry:
  %w = load i32, ptr getelementptr inbounds (<{ i8, i32, i16 }>, ptr @packed, i32 0, i32 1), align 1
  %h = load i16, ptr getelementptr inbounds (<{ i8, i32, i16 }>, ptr @packed, i32 0, i32 2), align 1
  %hs = sext i16 %h to i32
  %sum = add i32 %w, %hs
  store i32 %sum, ptr getelementptr inbounds (<{ i8, i32, i16 }>, ptr @packed, i32 0, i32 1), align 1
  store i16 4660, ptr getelementptr inbounds (<{ i8, i32, i16 }>, ptr @packed, i32 0, i32 2), align 1
  %w2 = load i32, ptr getelementptr inbounds (<{ i8, i32, i16 }>, ptr @packed, i32 0, i32 1), align 1
  %h2 = load i16, ptr getelementptr inbounds (<{ i8, i32, i16 }>, ptr @packed, i32 0, i32 2), align 1
  %hz = zext i16 %h2 to i32
  %first = load i8, ptr @packed, align 1
  %fz = zext i8 %first to i32
  %t = xor i32 %w2, %hz
  %r = add i32 %t, %fz
  ret i32 %r
}

define i64 @scratch_sum(i32 %n) {
entry:
  br label %fill
fill:
  %i = phi i32 [ 0, %entry ], [ %i1, %fill ]
  %w = zext i32 %i to i64
  %big = mul i64 %w, 4294967299
  %v = add i64 %big, 17
  %slot = getelementptr inbounds [8 x i64], ptr @scratch, i32 0, i32 %i
  store i64 %v, ptr %slot, align 8
  %i1 = add i32 %i, 1
  %more = icmp ult i32 %i1, 8
  br i1 %more, label %fill, label %read
read:
  %at = getelementptr inbounds [8 x i64], ptr @scratch, i32 0, i32 %n
  %x = load i64, ptr %at, align 8
  %y = load i64, ptr getelementptr inbounds ([8 x i64], ptr @scratch, i32 0, i32 7), align 8
  %r = add i64 %x, %y
  ret i64 %r
}
"#;

#[test]
fn globals_structs_and_arrays() {
    let qx = |q: i64| (q as u32) ^ ((q as u64 >> 32) as u32);
    let sum = 1u32
        .wrapping_add(-2i32 as u32)
        .wrapping_add(300_000)
        .wrapping_add(qx(-4_000_000_000_000))
        .wrapping_add(u32::from(b'h'))
        .wrapping_add(-5i32 as u32)
        .wrapping_add(1000)
        .wrapping_add(-7i32 as u32)
        .wrapping_add(qx(1_311_768_467_463_790_320))
        .wrapping_add(u32::from(b'e'));
    check(DATA, "sum_items", &[(&[], sum)]);
    check(DATA, "bump", &[(&[5], 5), (&[7], 12), (&[0xffff_ffff], 11)]);
    // The counter is zero in a fresh program: (30 + 0) * table[2 + x] + 0x8000 - 1.
    check(DATA, "through_pointers", &[(&[0], 30 * 30 + 0x7fff), (&[1], 30 * 40 + 0x7fff), (&[2], 30 * 50 + 0x7fff)]);
    let fill_and_sum = |n: u32| {
        (0..16u32).rev().fold(0u32, |acc, j| {
            let v = j * j + n;
            ((acc << 1).wrapping_add(v) ^ (v & 0xff)).wrapping_sub(v as u16 as i16 as i32 as u32)
        })
    };
    check(DATA, "fill_and_sum", &[(&[0], fill_and_sum(0)), (&[77], fill_and_sum(77)), (&[40000], fill_and_sum(40000))]);
    let unaligned = {
        let sum = 305_419_896u32.wrapping_add(-2i32 as u32);
        (sum ^ 0x1234) + 7
    };
    check(DATA, "unaligned", &[(&[], unaligned)]);
}

#[test]
fn structs_returned_through_memory_and_64_bit_memory() {
    for target in TARGETS {
        let made = |a: i32| (i64::from(a) * i64::from(a)) as u64 + u64::from(a as u32);
        check_wide_on(target, &[DATA], "made", &[(&[3], made(3)), (&[0xffff_0000], made(-65536)), (&[0x7fff_ffff], made(i32::MAX))]);
        let scratch = |n: u64| (n * 4_294_967_299 + 17) + (7 * 4_294_967_299 + 17);
        check_wide_on(target, &[DATA], "scratch_sum", &[(&[0], scratch(0)), (&[5], scratch(5))]);
    }
}

#[test]
fn switches() {
    // Two cases of the first switch go to one block, whose phi names the switch's block twice.
    let module = "
define i32 @classify(i32 %x) {
entry:
  switch i32 %x, label %other [
    i32 0, label %zero
    i32 1, label %join
    i32 7, label %seven
    i32 -1, label %neg
    i32 1000000, label %big
    i32 2, label %join
  ]
zero:
  ret i32 10
seven:
  %s = mul i32 %x, 11
  br label %join
neg:
  ret i32 -100
big:
  br label %join
other:
  %o = add i32 %x, 5
  br label %join
join:
  %v = phi i32 [ 11, %entry ], [ 11, %entry ], [ %s, %seven ], [ 33, %big ], [ %o, %other ]
  %r = shl i32 %v, 1
  ret i32 %r
}

define i32 @wide_switch(i32 %lo, i32 %hi) {
entry:
  %l = zext i32 %lo to i64
  %h = zext i32 %hi to i64
  %s = shl i64 %h, 32
  %x = or i64 %s, %l
  switch i64 %x, label %none [
    i64 5, label %a
    i64 4294967301, label %b
    i64 -1, label %c
  ]
a:
  ret i32 1
b:
  ret i32 2
c:
  ret i32 3
none:
  ret i32 0
}

define i32 @byte_switch(i32 %x) {
entry:
  %b = trunc i32 %x to i8
  switch i8 %b, label %none [
    i8 -1, label %a
    i8 65, label %b1
  ]
a:
  ret i32 1
b1:
  ret i32 2
none:
  ret i32 0
}";
    let classify = |x: u32| match x as i32 {
        0 => 10,
        1 | 2 => 22,
        7 => 154,
        -1 => -100i32 as u32,
        1_000_000 => 66,
        other => (other as u32).wrapping_add(5) << 1,
    };
    let inputs = [0u32, 1, 2, 7, 0xffff_ffff, 1_000_000, 3, 999, 0x8000_0000];
    let expected: Vec<([u32; 1], u32)> = inputs.iter().map(|&x| ([x], classify(x))).collect();
    let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
    check(module, "classify", &cases);
    check(module, "wide_switch", &[(&[5, 0], 1), (&[5, 1], 2), (&[0xffff_ffff, 0xffff_ffff], 3), (&[5, 2], 0), (&[6, 0], 0)]);
    check(module, "byte_switch", &[(&[0x1ff], 1), (&[0x41], 2), (&[0x4100], 0), (&[0xff41], 2)]);
}

#[test]
fn a_string_routine() {
    // The length of a string, a copy of it backwards on the stack, and `llvm.memcpy` as a call
    // of the `memcpy` this module has.
    let module = r#"
@msg = private unnamed_addr constant [12 x i8] c"Hello, SH-4\00", align 1

define i32 @length(ptr %s) {
entry:
  br label %loop
loop:
  %n = phi i32 [ 0, %entry ], [ %n1, %loop ]
  %p = getelementptr inbounds i8, ptr %s, i32 %n
  %c = load i8, ptr %p, align 1
  %end = icmp eq i8 %c, 0
  %n1 = add i32 %n, 1
  br i1 %end, label %done, label %loop
done:
  ret i32 %n
}

define ptr @memcpy(ptr %d, ptr %s, i32 %n) {
entry:
  %none = icmp eq i32 %n, 0
  br i1 %none, label %done, label %loop
loop:
  %i = phi i32 [ 0, %entry ], [ %i1, %loop ]
  %from = getelementptr inbounds i8, ptr %s, i32 %i
  %to = getelementptr inbounds i8, ptr %d, i32 %i
  %c = load i8, ptr %from, align 1
  store i8 %c, ptr %to, align 1
  %i1 = add i32 %i, 1
  %more = icmp ult i32 %i1, %n
  br i1 %more, label %loop, label %done
done:
  ret ptr %d
}

declare void @llvm.memcpy.p0.p0.i32(ptr noalias nocapture writeonly, ptr noalias nocapture readonly, i32, i1 immarg)
declare void @llvm.lifetime.start.p0(i64 immarg, ptr nocapture)
declare void @llvm.lifetime.end.p0(i64 immarg, ptr nocapture)

define i32 @reverse_sum(i32 %salt) {
entry:
  %buf = alloca [16 x i8], align 1
  %copy = alloca [16 x i8], align 1
  call void @llvm.lifetime.start.p0(i64 16, ptr nonnull %buf)
  %n = call i32 @length(ptr noundef nonnull @msg)
  call void @llvm.memcpy.p0.p0.i32(ptr noundef nonnull align 1 dereferenceable(12) %copy, ptr noundef nonnull align 1 dereferenceable(12) @msg, i32 12, i1 false)
  br label %rev
rev:
  %i = phi i32 [ 0, %entry ], [ %i1, %rev ]
  %back = sub i32 %n, %i
  %from = add i32 %back, -1
  %src = getelementptr inbounds [16 x i8], ptr %copy, i32 0, i32 %from
  %c = load i8, ptr %src, align 1
  %dst = getelementptr inbounds [16 x i8], ptr %buf, i32 0, i32 %i
  store i8 %c, ptr %dst, align 1
  %i1 = add nuw nsw i32 %i, 1
  %more = icmp ult i32 %i1, %n
  br i1 %more, label %rev, label %sum
sum:
  %j = phi i32 [ 0, %rev ], [ %j1, %sum ]
  %acc = phi i32 [ %salt, %rev ], [ %acc1, %sum ]
  %p = getelementptr inbounds [16 x i8], ptr %buf, i32 0, i32 %j
  %ch = load i8, ptr %p, align 1
  %cz = zext i8 %ch to i32
  %j1 = add nuw nsw i32 %j, 1
  %term = mul i32 %cz, %j1
  %acc1 = add i32 %acc, %term
  %go = icmp ult i32 %j1, %n
  br i1 %go, label %sum, label %out
out:
  call void @llvm.lifetime.end.p0(i64 16, ptr nonnull %buf)
  ret i32 %acc1
}"#;
    let reverse_sum =
        |salt: u32| b"Hello, SH-4".iter().rev().enumerate().fold(salt, |acc, (j, &c)| acc.wrapping_add(u32::from(c) * (j as u32 + 1)));
    check(module, "reverse_sum", &[(&[0], reverse_sum(0)), (&[0xffff_fff0], reverse_sum(0xffff_fff0))]);
}

const DIVIDE: &str = "
define i32 @divide(i32 %a, i32 %b) {
entry:
  %q = udiv i32 %a, %b
  %r = urem i32 %a, %b
  %sq = sdiv i32 %a, %b
  %sr = srem i32 %a, %b
  %t1 = mul i32 %q, 3
  %t2 = add i32 %t1, %r
  %t3 = mul i32 %sq, 5
  %t4 = xor i32 %t2, %t3
  %t5 = add i32 %t4, %sr
  ret i32 %t5
}

define i32 @shifts(i32 %a, i32 %n) {
entry:
  %l = shl i32 %a, %n
  %r = lshr i32 %a, %n
  %s = ashr i32 %a, %n
  %t1 = xor i32 %l, %r
  %t2 = add i32 %t1, %s
  ret i32 %t2
}

define i64 @wide_divide(i32 %alo, i32 %ahi, i32 %blo, i32 %bhi) {
entry:
  %al = zext i32 %alo to i64
  %ah = zext i32 %ahi to i64
  %as = shl i64 %ah, 32
  %a = or i64 %as, %al
  %bl = zext i32 %blo to i64
  %bh = zext i32 %bhi to i64
  %bs = shl i64 %bh, 32
  %b = or i64 %bs, %bl
  %q = udiv i64 %a, %b
  %r = urem i64 %a, %b
  %sq = sdiv i64 %a, %b
  %sr = srem i64 %a, %b
  %t1 = mul i64 %q, 3
  %t2 = add i64 %t1, %r
  %t3 = mul i64 %sq, 5
  %t4 = xor i64 %t2, %t3
  %t5 = add i64 %t4, %sr
  ret i64 %t5
}

define i64 @wide_shifts(i32 %alo, i32 %ahi, i32 %n) {
entry:
  %al = zext i32 %alo to i64
  %ah = zext i32 %ahi to i64
  %as = shl i64 %ah, 32
  %a = or i64 %as, %al
  %c = zext i32 %n to i64
  %l = shl i64 %a, %c
  %r = lshr i64 %a, %c
  %s = ashr i64 %a, %c
  %t1 = xor i64 %l, %r
  %t2 = add i64 %t1, %s
  ret i64 %t2
}";

#[test]
fn division_and_shifts_through_the_runtime() {
    let divide = |a: u32, b: u32| {
        let (sa, sb) = (a as i32, b as i32);
        ((a / b).wrapping_mul(3).wrapping_add(a % b) ^ (sa.wrapping_div(sb) as u32).wrapping_mul(5))
            .wrapping_add(sa.wrapping_rem(sb) as u32)
    };
    let shifts = |a: u32, n: u32| ((a << n) ^ (a >> n)).wrapping_add((a as i32 >> n) as u32);
    let wide_divide = |a: u64, b: u64| {
        let (sa, sb) = (a as i64, b as i64);
        ((a / b).wrapping_mul(3).wrapping_add(a % b) ^ (sa.wrapping_div(sb) as u64).wrapping_mul(5))
            .wrapping_add(sa.wrapping_rem(sb) as u64)
    };
    let wide_shifts = |a: u64, n: u32| ((a << n) ^ (a >> n)).wrapping_add((a as i64 >> n) as u64);
    let pairs = [
        (100u32, 7u32),
        (7, 100),
        (0xffff_ffff, 2),
        (0x8000_0000, 3),
        (0xffff_ff9c, 7),
        (100, 0xffff_fff9),
        (0xdead_beef, 0x1234),
        (5, 5),
        (0, 9),
    ];
    let counts = [(0x8123_4567u32, 0u32), (0x8123_4567, 1), (0x8123_4567, 13), (0x7fff_ffff, 31), (0xf000_000f, 16)];
    let wides = [
        (1000u64, 7u64),
        (0xffff_ffff_ffff_ffff, 3),
        (0x8000_0000_0000_0000, 0xffff_ffff),
        (0x0123_4567_89ab_cdef, 0x1_0000_0001),
        (0xffff_ffff_ffff_ff9c, 7),
        (12345, 0xffff_ffff_ffff_fff9),
        (5, 0x8000_0000_0000_0000),
    ];
    let wide_counts = [
        (0x8123_4567_89ab_cdefu64, 0u32),
        (0x8123_4567_89ab_cdef, 1),
        (0x8123_4567_89ab_cdef, 31),
        (0x8123_4567_89ab_cdef, 32),
        (0x7123_4567_89ab_cdef, 63),
        (1, 45),
    ];
    for target in TARGETS {
        let modules = [DIVIDE, RUNTIME];
        let expected: Vec<([u32; 2], u32)> = pairs.iter().map(|&(a, b)| ([a, b], divide(a, b))).collect();
        let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
        check_on(target, &modules, "divide", &cases);
        let expected: Vec<([u32; 2], u32)> = counts.iter().map(|&(a, n)| ([a, n], shifts(a, n))).collect();
        let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
        check_on(target, &modules, "shifts", &cases);
        let expected: Vec<([u32; 4], u64)> =
            wides.iter().map(|&(a, b)| ([a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32], wide_divide(a, b))).collect();
        let cases: Vec<(&[u32], u64)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
        check_wide_on(target, &modules, "wide_divide", &cases);
        let expected: Vec<([u32; 3], u64)> =
            wide_counts.iter().map(|&(a, n)| ([a as u32, (a >> 32) as u32, n], wide_shifts(a, n))).collect();
        let cases: Vec<(&[u32], u64)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
        check_wide_on(target, &modules, "wide_shifts", &cases);
    }
}

#[test]
fn the_sh2_shifts_by_a_register_through_the_runtime_and_the_sh4_does_not() {
    let sh2 = support::assembly(ra_asm_backend::SuperH::Sh2, &[DIVIDE]);
    let sh4 = support::assembly(ra_asm_backend::SuperH::Sh4, &[DIVIDE]);
    assert!(sh2.contains("__ra_shl32") && sh2.contains("__ra_ashr32") && !sh2.contains("shld") && !sh2.contains("shad"));
    assert!(sh4.contains("shld") && sh4.contains("shad") && !sh4.contains("__ra_shl32"));
    for assembly in [&sh2, &sh4] {
        for helper in
            ["__ra_udiv32", "__ra_urem32", "__ra_sdiv32", "__ra_srem32", "__ra_udiv64", "__ra_srem64", "__ra_shl64", "__ra_ashr64"]
        {
            assert!(assembly.contains(helper), "no call of {helper}");
        }
    }
}
