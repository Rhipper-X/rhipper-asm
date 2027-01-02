# Where a program starts. The kernel enters it with
#
#   r3  the count of arguments        r8   where the image of a thread's own data is
#   r4  their addresses               r9   the bytes of that image the file has
#   r5  the environment's addresses   r10  the bytes a thread's own data takes in memory
#   r6  the count of those            r11  the address of this code's descriptor
#   r7  the first thread's id         r12  the size of the pages the heap is made of
#
# and a stack in r1. It sets the table of contents, gives the first thread its own data, runs the
# functions of `.init_array`, calls `main` with the arguments and the environment, and ends the
# process with what `main` gave.
#
# `ra_thread_image` keeps four words for the threads made later: where the image is, its bytes in
# the file and in memory, and the block the first thread's own data is in.

        .section .opd
        .global _start
_start: .quad   ._start, .TOC.@tocbase, 0

        .section .toc
.image_at:  .tc ra_thread_image[TC], ra_thread_image
.starts_at: .tc __init_array_start[TC], __init_array_start
.ends_at:   .tc __init_array_end[TC], __init_array_end

        .bss
        .balign 8
        .global ra_thread_image
ra_thread_image: .space 16

        .text
._start:
        lwz     2, 4(11)                # the table of contents, from this code's descriptor
        stdu    1, -176(1)
        std     3, 112(1)
        std     4, 120(1)
        std     5, 128(1)
        ld      12, .image_at@toc(2)
        stw     8, 0(12)
        stw     9, 4(12)
        stw     10, 8(12)
        addis   3, 10, 1                # with the header of 48 bytes, in whole pages of 64 kilobytes
        addi    3, 3, 0x2f
        clrrwi  3, 3, 16
        li      4, 0x200
        addi    5, 12, 12
        li      11, 348
        sc
        cmpdi   3, 0
        bne     .fail
        ld      12, .image_at@toc(2)
        lwz     8, 0(12)
        lwz     9, 4(12)
        lwz     13, 12(12)
        addi    6, 13, 0x30             # the data is after the header
        li      7, 0
.copy:  cmpld   7, 9
        bge     .copied
        lbzx    0, 8, 7
        stbx    0, 6, 7
        addi    7, 7, 1
        b       .copy
.copied:
        addi    13, 13, 0x7030          # r13 is 0x7000 past where the data starts
        ld      30, .starts_at@toc(2)
        ld      31, .ends_at@toc(2)
.each:  cmpld   30, 31
        bge     .enter
        ld      11, 0(30)               # the address of a function's descriptor
        addi    30, 30, 8
        cmpldi  11, 0
        beq     .each
        std     2, 40(1)
        lwz     0, 0(11)
        lwz     2, 4(11)
        mtctr   0
        bctrl
        ld      2, 40(1)
        b       .each
.enter: ld      3, 112(1)
        ld      4, 120(1)
        ld      5, 128(1)
        bl      main
        nop
.leave: li      11, 22                  # ends the process with what is in r3
        sc
.fail:  li      3, -1
        b       .leave
