# Where the boot code enters the program: the stack, the zeroed storage, then `main`.
        .section .start
        .global _start
_start:
        lui     $sp, %hi(stack_top)
        addiu   $sp, $sp, %lo(stack_top)
        lui     $t0, %hi(__bss_start)
        addiu   $t0, $t0, %lo(__bss_start)
        lui     $t1, %hi(__bss_end)
        addiu   $t1, $t1, %lo(__bss_end)
clear:
        sltu    $t2, $t0, $t1
        beqz    $t2, cleared
        nop
        sw      $zero, 0($t0)
        b       clear
        addiu   $t0, $t0, 4             # in the delay slot
cleared:
        jal     main
        nop
        b       spin                    # in another section: a branch the linker fills in
        nop

        .text
        .global spin
spin:
        b       spin
        addiu   $s1, $s1, 1             # in the delay slot: the turns of the loop, counted

        .bss
        .align  4
stack:
        .space  4096
stack_top:
