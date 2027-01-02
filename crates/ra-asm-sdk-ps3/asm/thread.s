# Threads whose function may simply return, each with its own data.
#
# A thread has a block from the heap: 48 bytes of a header, the thread's own data made from the
# program's image of it, which the start code keeps the place of, and a record of what to call:
#
#   +0  the address of the function's descriptor
#   +8  what it is given
#
# r13 is 0x7030 past the block's start, by which a thread's end finds the block and frees it.

        .section .opd
        .global ra_thread_create, ra_thread_exit
ra_thread_create: .quad .ra_thread_create, .TOC.@tocbase, 0
ra_thread_exit:   .quad .ra_thread_exit, .TOC.@tocbase, 0
begin:            .quad .begin, .TOC.@tocbase, 0

        .section .toc
.image_at: .tc  ra_thread_image[TC], ra_thread_image
.begin_at: .tc  begin[TC], begin

        .text
# r3 where the thread's id goes, r4 its function, r5 what that is given, r6 the priority, r7 the
# stack's size, r8 the flags, r9 the name. Makes the thread and starts it.
.ra_thread_create:
        mflr    0
        std     0, 16(1)
        stdu    1, -208(1)
        std     3, 112(1)
        std     4, 120(1)
        std     5, 128(1)
        std     6, 136(1)
        std     7, 144(1)
        std     8, 152(1)
        std     9, 160(1)
        std     30, 192(1)
        std     31, 200(1)
        ld      4, .image_at@toc(2)
        lwz     31, 8(4)
        addi    31, 31, 15
        clrrdi  31, 31, 4
        addi    31, 31, 0x30            # the record is this far into the block
        addi    3, 31, 16
        bl      ra_malloc
        nop
        cmpldi  3, 0
        beq     .no_room
        mr      30, 3
        li      4, 0
        addi    5, 31, 16
        bl      memset
        nop
        ld      6, .image_at@toc(2)
        addi    3, 30, 0x30
        lwz     4, 0(6)
        lwz     5, 4(6)
        bl      memcpy
        nop
        add     5, 30, 31
        ld      0, 120(1)
        stw     0, 0(5)
        ld      0, 128(1)
        std     0, 8(5)
        ld      0, .begin_at@toc(2)     # the two words the kernel asks for
        stw     0, 168(1)
        addi    0, 30, 0x7030
        stw     0, 172(1)
        ld      3, 112(1)
        addi    4, 1, 168
        li      6, 0
        ld      7, 136(1)
        ld      8, 144(1)
        ld      9, 152(1)
        ld      10, 160(1)
        bl      sys_ppu_thread_create
        nop
        cmpdi   3, 0
        bne     .not_made
        ld      3, 112(1)
        ld      3, 0(3)
        bl      sys_ppu_thread_start
        nop
.made:  ld      30, 192(1)
        ld      31, 200(1)
        addi    1, 1, 208
        ld      0, 16(1)
        mtlr    0
        blr
.not_made:
        mr      31, 3                   # the kernel's error, once the block is given back
        mr      3, 30
        bl      ra_free
        nop
        mr      3, 31
        b       .made
.no_room:
        lis     3, 0x8001               # RA_PS3_ENOMEM
        ori     3, 3, 4
        b       .made

# Where each thread starts, with its record in r3: calls its function, and ends the thread with
# what that gave.
.begin: stdu    1, -112(1)
        std     2, 40(1)
        lwz     11, 0(3)
        ld      3, 8(3)
        lwz     0, 0(11)
        lwz     2, 4(11)
        mtctr   0
        bctrl
        ld      2, 40(1)

# Ends the thread that calls it with r3. Its block is not read again, so it is given back first;
# the first thread's is no block of the heap and stays.
.ra_thread_exit:
        stdu    1, -128(1)
        std     3, 112(1)
        addi    3, 13, -0x7030
        ld      4, .image_at@toc(2)
        lwz     4, 12(4)
        cmplw   3, 4
        beq     .first
        bl      ra_free
        nop
.first: ld      3, 112(1)
        bl      sys_ppu_thread_exit
        nop
        trap
