! The sum of a table of longs: each turns the sum left by five bits and goes into it by
! exclusive or. `r4` is the table and `r5` the count of its longs; the sum comes back in `r0`.
        .text
        .global checksum
        .global factor
        .global mask
checksum:
        mov     #0,r0
next:
        rotl    r0
        rotl    r0
        rotl    r0
        rotl    r0
        rotl    r0
        mov.l   @r4+,r1
        xor     r1,r0
        dt      r5
        bf      next
        rts
        nop
! Constants the other object loads from the code, as a compiler's literal pool is loaded.
factor:
        .short  1234
        .align  2
mask:
        .long   0xffff

        .section .rodata
        .global table
table:
        .long   0x01234567, 0x89abcdef, 0xdeadbeef, 0x0badf00d
        .long   0x00000001, 0x80000000, 0x7fffffff, 0xffffffff
        .long   0x13579bdf, 0x02468ace, 0x31415926, 0x27182818
        .long   0x16180339, 0x14142135, 0x17320508, 0x22360679
