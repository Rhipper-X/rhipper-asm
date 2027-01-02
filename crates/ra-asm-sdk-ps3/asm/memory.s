# The four functions on memory and text a C compiler calls by itself. Each goes by doublewords
# and ends by bytes; the processor reads and writes a doubleword at any address.

        .section .opd
        .global memcpy, memset, memcmp, strlen
memcpy: .quad   .memcpy, .TOC.@tocbase, 0
memset: .quad   .memset, .TOC.@tocbase, 0
memcmp: .quad   .memcmp, .TOC.@tocbase, 0
strlen: .quad   .strlen, .TOC.@tocbase, 0

        .text
# To r3 from r4, r5 bytes, which do not overlap. Gives r3.
.memcpy:
        mr      6, 3
        srdi    7, 5, 3
        cmpdi   7, 0
        beq     .copy_rest
        mtctr   7
.copy_wide:
        ld      0, 0(4)
        std     0, 0(6)
        addi    4, 4, 8
        addi    6, 6, 8
        bdnz    .copy_wide
.copy_rest:
        andi.   5, 5, 7
        beqlr
        mtctr   5
.copy_byte:
        lbz     0, 0(4)
        stb     0, 0(6)
        addi    4, 4, 1
        addi    6, 6, 1
        bdnz    .copy_byte
        blr

# At r3, the low byte of r4, r5 times. Gives r3.
.memset:
        mr      6, 3
        rlwimi  4, 4, 8, 16, 23         # the byte in all eight of the register's
        rlwimi  4, 4, 16, 0, 15
        rldimi  4, 4, 32, 0
        srdi    7, 5, 3
        cmpdi   7, 0
        beq     .set_rest
        mtctr   7
.set_wide:
        std     4, 0(6)
        addi    6, 6, 8
        bdnz    .set_wide
.set_rest:
        andi.   5, 5, 7
        beqlr
        mtctr   5
.set_byte:
        stb     4, 0(6)
        addi    6, 6, 1
        bdnz    .set_byte
        blr

# The r5 bytes at r3 against those at r4: below zero, zero or above, by the first that differs.
.memcmp:
        srdi    6, 5, 3
        cmpdi   6, 0
        beq     .compare_rest
        mtctr   6
.compare_wide:
        ld      7, 0(3)                 # the first byte is the highest, so the order is the bytes'
        ld      8, 0(4)
        cmpld   7, 8
        bne     .differ
        addi    3, 3, 8
        addi    4, 4, 8
        bdnz    .compare_wide
.compare_rest:
        andi.   5, 5, 7
        beq     .same
        mtctr   5
.compare_byte:
        lbz     7, 0(3)
        lbz     8, 0(4)
        cmpld   7, 8
        bne     .differ
        addi    3, 3, 1
        addi    4, 4, 1
        bdnz    .compare_byte
.same:  li      3, 0
        blr
.differ:
        li      3, 1
        bgtlr
        li      3, -1
        blr

# The bytes of the text at r3 before its zero.
.strlen:
        mr      4, 3
.look:  lbz     0, 0(4)
        cmpwi   0, 0
        beq     .ended
        addi    4, 4, 1
        b       .look
.ended: sub     3, 4, 3
        blr
