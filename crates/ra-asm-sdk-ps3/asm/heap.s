# A heap over the kernel's memory calls: first fit, in a list of the free blocks by address.
#
# A block starts with 16 bytes of its own, and its size, which counts them, is a multiple of 16:
#
#   +0  the size
#   +4  of a free block the address of the next, zero after the last; of one in use the mark
#       0x52414d35, which is odd and so no address
#
# What the program gets is past those, so it is a multiple of 16 too. Memory comes from the kernel
# a megabyte at a time, or as much as is asked when that is more, and stays with the heap. One
# thread at a time is in the heap; another sleeps a little and looks again.

        .section .opd
        .global ra_malloc, ra_free
ra_malloc: .quad .ra_malloc, .TOC.@tocbase, 0
ra_free:   .quad .ra_free, .TOC.@tocbase, 0

        .section .toc
.heap_at: .tc   heap[TC], heap

        .bss
        .balign 8
heap:   .space  8                       # the lock, and the first free block where a block has its next

        .text
# At least r3 bytes, or zero when there is no room.
.ra_malloc:
        lis     4, 0x7fff
        cmpld   3, 4
        bgt     .never
        mflr    0
        std     0, 16(1)
        stdu    1, -160(1)
        std     28, 128(1)
        std     29, 136(1)
        std     30, 144(1)
        std     31, 152(1)
        ld      28, .heap_at@toc(2)
        addi    29, 3, 31               # with the block's own bytes, and up to a multiple of 16
        clrrdi  29, 29, 4
        bl      .lock
.again: mr      5, 28
.look:  lwz     6, 4(5)
        cmplwi  6, 0
        beq     .grow
        lwz     7, 0(6)
        cmplw   7, 29
        bge     .found
        mr      5, 6
        b       .look

.found: sub     8, 7, 29
        cmplwi  8, 32
        blt     .whole
        add     9, 6, 29                # its start is given, and the rest takes its place
        stw     8, 0(9)
        lwz     10, 4(6)
        stw     10, 4(9)
        stw     9, 4(5)
        stw     29, 0(6)
        b       .given
.whole: lwz     8, 4(6)                 # too little would be left: all of it is given
        stw     8, 4(5)
.given: lis     0, 0x5241
        ori     0, 0, 0x4d35
        stw     0, 4(6)
        addi    3, 6, 16
.leave: bl      .unlock
        ld      28, 128(1)
        ld      29, 136(1)
        ld      30, 144(1)
        ld      31, 152(1)
        addi    1, 1, 160
        ld      0, 16(1)
        mtlr    0
        blr
.never: li      3, 0
        blr

.grow:  addis   30, 29, 1               # what is asked, in whole pages of 64 kilobytes
        addi    30, 30, -1
        clrrdi  30, 30, 16
        lis     31, 0x10
        cmpld   30, 31
        bge     .exact
        bl      .ask
        cmpdi   3, 0
        beq     .got
.exact: mr      31, 30
        bl      .ask
        cmpdi   3, 0
        beq     .got
        li      3, 0
        b       .leave
.got:   lwz     6, 112(1)
        stw     31, 0(6)
        bl      .insert
        b       .again

# Asks the kernel for r31 bytes, whose address it writes in the caller's frame.
.ask:   mr      3, 31
        li      4, 0x200
        addi    5, 1, 112
        li      11, 348
        sc
        blr

# Gives back what `ra_malloc` gave; zero is nothing. What it never gave, or has back already, stops
# the program at the trap.
.ra_free:
        cmpldi  3, 0
        beqlr
        mflr    0
        std     0, 16(1)
        stdu    1, -144(1)
        std     28, 128(1)
        std     29, 136(1)
        ld      28, .heap_at@toc(2)
        addi    29, 3, -16
        bl      .lock
        lwz     0, 4(29)
        lis     4, 0x5241
        ori     4, 4, 0x4d35
        cmplw   0, 4
        beq     .ours
        trap
.ours:  mr      6, 29
        bl      .insert
        bl      .unlock
        ld      28, 128(1)
        ld      29, 136(1)
        addi    1, 1, 144
        ld      0, 16(1)
        mtlr    0
        blr

# Puts the block at r6 in the list, and makes it one with a free one it touches.
.insert:
        mr      5, 28
.where: lwz     7, 4(5)
        cmplwi  7, 0
        beq     .here
        cmplw   7, 6
        bgt     .here
        mr      5, 7
        b       .where
.here:  stw     7, 4(6)
        stw     6, 4(5)
        lwz     8, 0(6)
        add     9, 6, 8
        cmplw   9, 7
        bne     .before
        lwz     9, 0(7)                 # the next starts where this ends
        add     8, 8, 9
        stw     8, 0(6)
        lwz     9, 4(7)
        stw     9, 4(6)
.before:
        cmplw   5, 28
        beqlr                           # there is none before
        lwz     9, 0(5)
        add     10, 5, 9
        cmplw   10, 6
        bnelr
        add     9, 9, 8                 # this starts where the one before ends
        stw     9, 0(5)
        lwz     9, 4(6)
        stw     9, 4(5)
        blr

.lock:  lwarx   0, 0, 28
        cmpwi   0, 0
        bne     .busy
        li      0, 1
        stwcx.  0, 0, 28
        bne     .lock
        isync
        blr
.busy:  li      3, 50                   # microseconds, in which the other goes on
        li      11, 141
        sc
        b       .lock

.unlock:
        lwsync
        li      0, 0
        stw     0, 0(28)
        blr
