! The program: five results kept in memory, and a pattern in the frame buffer the video
! output is pointed at.
        .text
        .global main
main:
        sts.l   pr,@-r15

        ! The sum of the table, which another object has and works out. A sum of zero is
        ! none: the branch for it goes to the other object's loop.
        mov.l   table_at,r4
        bsr     checksum
        mov     #16,r5                  ! in the delay slot: the table's words
        tst     r0,r0
        bt      hang
        mov.l   results_at,r8
        mov.l   r0,@r8

        ! A product, one factor a word of the other object's code and one a word of this.
        mov.w   factor,r2
        mov.w   other_factor,r3
        mul.l   r2,r3
        sts     macl,r2
        mov.l   r2,@(4,r8)

        ! A shift and an exclusive or, with a long of the other object's code.
        mov.l   number,r2
        shlr2   r2
        shlr2   r2
        mov.l   mask,r3
        xor     r3,r2
        mov.l   r2,@(8,r8)

        ! The table's fourth word, through an address kept in the data.
        mov.l   pointer_at,r2
        mov.l   @r2,r2
        mov.l   @r2,r2
        mov.l   r2,@(12,r8)

        ! A counter in the zeroed storage, counted up from the zero it starts at.
        mov.l   counter_at,r2
        mov.l   @r2,r3
        add     #7,r3
        mov.l   r3,@r2
        mov.l   r3,@(16,r8)

        ! The frame buffer at the start of the video memory, 16 bits a pixel: a ramp of red
        ! along the first line, and the second line's first pixel blue.
        mov.l   vram_at,r1
        mov     #0,r2
        mov.w   width,r3
row:
        mov     r2,r0
        and     #31,r0
        shll8   r0
        shll2   r0
        shll    r0
        mov.w   r0,@r1
        add     #2,r1
        add     #1,r2
        cmp/eq  r3,r2
        bf      row
        mov     #31,r0
        mov.w   r0,@r1

        ! The video output: the buffer's address, 320 by 240 pixels of two bytes, shown.
        mov.l   fb_r_sof1,r1
        mov     #0,r0
        mov.l   r0,@r1
        mov.l   fb_r_size,r1
        mov.l   size,r0
        mov.l   r0,@r1
        mov.l   fb_r_ctrl,r1
        mov     #5,r0
        mov.l   r0,@r1

        lds.l   @r15+,pr
        rts
        nop

        .align  2
table_at:
        .long   table
results_at:
        .long   results
pointer_at:
        .long   pointer
counter_at:
        .long   counter
number:
        .long   0x12345678
vram_at:
        .long   0xa5000000
fb_r_sof1:
        .long   0xa05f8050
fb_r_size:
        .long   0xa05f805c
fb_r_ctrl:
        .long   0xa05f8044
size:
        .long   0x0013bc9f              ! 160 longs a line, 240 lines, no bytes between two
other_factor:
        .short  5678
width:
        .short  320

        .data
        .global results
results:
        .space  20
pointer:
        .long   table+12

        .bss
counter:
        .space  4
