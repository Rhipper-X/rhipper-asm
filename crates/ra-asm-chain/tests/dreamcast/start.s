! Where the boot ROM enters the program: the stack, the zeroed storage, then `main`.
        .section .start
        .global _start
        .global hang
_start:
        mov.l   stack_at,r15
        mov.l   bss_start_at,r1
        mov.l   bss_end_at,r2
        mov     #0,r0
clear:
        cmp/hs  r2,r1
        bt      cleared
        mov.l   r0,@r1
        bra     clear
        add     #4,r1                   ! in the delay slot
cleared:
        bsr     main                    ! in another object: a branch the linker fills in
        nop
hang:
        bra     hang
        add     #1,r9                   ! in the delay slot: the turns of the loop, counted
        .align  2
stack_at:
        .long   stack_top
bss_start_at:
        .long   ___bss_start
bss_end_at:
        .long   ___bss_end

        .bss
        .align  4
stack:
        .space  4096
stack_top:
