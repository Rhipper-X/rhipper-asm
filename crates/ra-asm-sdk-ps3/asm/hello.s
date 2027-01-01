# A first program: writes a line to the terminal and ends with a code a test knows.

        .section .opd
        .global main
main:   .quad   .main, .TOC.@tocbase, 0

        .text
.main:  mflr    0
        std     0, 16(1)
        stdu    1, -128(1)
        li      3, 0                    # the terminal's first channel
        ld      4, .line_at@toc(2)
        li      5, 25
        addi    6, 1, 112               # where the count of bytes written goes
        bl      sys_tty_write
        nop
        li      3, 42
        addi    1, 1, 128
        ld      0, 16(1)
        mtlr    0
        blr

        .section .toc
.line_at: .tc   line[TC], line

        .rodata
line:   .ascii  "hello from our own tools\n"
