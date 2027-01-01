# Where a program starts. The kernel enters it with
#
#   r3  the count of arguments        r8   where the image of a thread's own data is
#   r4  their addresses               r9   the bytes of that image the file has
#   r5  the environment's addresses   r10  the bytes a thread's own data takes in memory
#   r6  the count of those            r11  the address of this code's descriptor
#   r7  the first thread's id         r12  the size of the pages the heap is made of
#
# and a stack in r1. It sets the table of contents, gives the first thread its own data, calls
# `main` with the arguments and the environment, and ends the process with what `main` gave.

        .section .opd
        .global _start
_start: .quad   ._start, .TOC.@tocbase, 0

        .text
._start:
        lwz     2, 4(11)                # the table of contents, from this code's descriptor
        stdu    1, -176(1)
        std     3, 112(1)
        std     4, 120(1)
        std     5, 128(1)
        cmpdi   10, 0
        beq     .enter                  # the program has no data of a thread's own
        std     8, 136(1)
        std     9, 144(1)
        std     10, 152(1)
        lis     12, 1
        addi    12, 12, -0x30
        cmpld   10, 12
        bgt     .fail                   # more than the one block this asks for holds
        lis     3, 1                    # a block of 64 kilobytes, in pages of that size
        li      4, 0x200
        addi    5, 1, 160
        li      11, 348
        sc
        cmpdi   3, 0
        bne     .fail
        lwz     13, 160(1)
        ld      8, 136(1)
        ld      9, 144(1)
        addi    6, 13, 0x30             # the data is after a header of 48 bytes
        li      7, 0
.copy:  cmpld   7, 9
        bge     .copied
        lbzx    0, 8, 7
        stbx    0, 6, 7
        addi    7, 7, 1
        b       .copy
.copied:
        addi    13, 13, 0x7030          # r13 is 0x7000 past where the data starts
.enter: ld      3, 112(1)
        ld      4, 120(1)
        ld      5, 128(1)
        bl      main
        nop
.leave: li      11, 22                  # ends the process with what is in r3
        sc
.fail:  li      3, -1
        b       .leave
