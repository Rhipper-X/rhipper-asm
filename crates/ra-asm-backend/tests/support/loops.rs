//! Loops and joins of several shapes, for the tests of how the blocks are laid out.

/// The module, of 64-bit integers: the tests of the 32-bit processors read it with them made of 32 bits.
pub(crate) const LOOPS: &str = "define i64 @sum(i64 %n) {
entry:
  br label %head
head:
  %i = phi i64 [ 0, %entry ], [ %j, %body ]
  %t = phi i64 [ 0, %entry ], [ %u, %body ]
  %more = icmp ult i64 %i, %n
  br i1 %more, label %body, label %done
body:
  %u = add i64 %t, %i
  %j = add i64 %i, 1
  br label %head
done:
  ret i64 %t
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
define i64 @past(i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %j, %loop ]
  %j = add i64 %i, 1
  %more = icmp ult i64 %j, %n
  br i1 %more, label %loop, label %done
done:
  ret i64 %i
}
define i64 @first(i64 %n, i64 %limit) {
entry:
  br label %head
head:
  %i = phi i64 [ 0, %entry ], [ %j, %next ]
  %more = icmp ult i64 %i, %n
  br i1 %more, label %body, label %none
body:
  %sq = mul i64 %i, %i
  %over = icmp ugt i64 %sq, %limit
  br i1 %over, label %found, label %next
next:
  %j = add i64 %i, 1
  br label %head
found:
  ret i64 %i
none:
  ret i64 -1
}
define i64 @grid(i64 %n, i64 %m) {
entry:
  br label %outer
outer:
  %i = phi i64 [ 0, %entry ], [ %i1, %after ]
  %s = phi i64 [ 0, %entry ], [ %s1, %after ]
  %oc = icmp ult i64 %i, %n
  br i1 %oc, label %inner, label %done
inner:
  %j = phi i64 [ 0, %outer ], [ %j1, %step ]
  %s1 = phi i64 [ %s, %outer ], [ %s2, %step ]
  %ic = icmp ult i64 %j, %m
  br i1 %ic, label %step, label %after
step:
  %p = mul i64 %i, %j
  %s2 = add i64 %s1, %p
  %j1 = add i64 %j, 1
  br label %inner
after:
  %i1 = add i64 %i, 1
  br label %outer
done:
  ret i64 %s
}
define i64 @middle(i64 %a, i64 %n) {
entry:
  %c = icmp eq i64 %a, 0
  br i1 %c, label %x, label %y
x:
  %i = phi i64 [ 0, %entry ], [ %k, %y ]
  %s = phi i64 [ 0, %entry ], [ %t2, %y ]
  %j = add i64 %i, 1
  %t = add i64 %s, %j
  br label %y
y:
  %i2 = phi i64 [ 100, %entry ], [ %j, %x ]
  %s2 = phi i64 [ 5, %entry ], [ %t, %x ]
  %k = add i64 %i2, 2
  %t2 = add i64 %s2, %k
  %more = icmp ult i64 %k, %n
  br i1 %more, label %x, label %done
done:
  ret i64 %t2
}
define i64 @kinds(i64 %n) {
entry:
  br label %head
head:
  %i = phi i64 [ 0, %entry ], [ %j, %latch ]
  %s = phi i64 [ 0, %entry ], [ %s1, %latch ]
  %more = icmp ult i64 %i, %n
  br i1 %more, label %body, label %done
body:
  %k = and i64 %i, 3
  switch i64 %k, label %other [
    i64 0, label %zero
    i64 1, label %one
    i64 2, label %two
  ]
zero:
  br label %latch
one:
  br label %latch
two:
  br label %latch
other:
  br label %latch
latch:
  %add = phi i64 [ 1, %zero ], [ 10, %one ], [ 100, %two ], [ 1000, %other ]
  %s1 = add i64 %s, %add
  %j = add i64 %i, 1
  br label %head
done:
  ret i64 %s
}
define i64 @either(i64 %a, i64 %b) {
entry:
  %c = icmp ult i64 %a, %b
  br i1 %c, label %low, label %high
low:
  br label %join
high:
  br label %join
join:
  %r = phi i64 [ %a, %low ], [ %b, %high ]
  %q = mul i64 %r, 3
  ret i64 %q
}
define i64 @pick(i64 %a, i64 %b) {
entry:
  %c = icmp ult i64 %a, %b
  br i1 %c, label %low, label %high
low:
  %x = add i64 %a, 1
  br label %join
high:
  br label %join
join:
  %r = phi i64 [ %x, %low ], [ %b, %high ]
  %y = phi i64 [ 7, %low ], [ %a, %high ]
  %z = add i64 %r, %y
  ret i64 %z
}
";
