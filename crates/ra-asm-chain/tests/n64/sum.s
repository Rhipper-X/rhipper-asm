# The sum of a table of words: each turns the sum left by five bits and goes into it by
# exclusive or. `$a0` is the table and `$a1` the count of its words; the sum comes back in `$v0`.
        .text
        .global checksum
checksum:
        addu    $v0, $zero, $zero
next:
        beqz    $a1, done
        nop
        lw      $t0, 0($a0)
        sll     $t1, $v0, 5
        srl     $t2, $v0, 27
        or      $v0, $t1, $t2
        xor     $v0, $v0, $t0
        addiu   $a0, $a0, 4
        b       next
        addiu   $a1, $a1, -1            # in the delay slot
done:
        jr      $ra
        nop

        .rodata
        .global table
table:
        .word   0x01234567, 0x89abcdef, 0xdeadbeef, 0x0badf00d
        .word   0x00000001, 0x80000000, 0x7fffffff, 0xffffffff
        .word   0x13579bdf, 0x02468ace, 0x31415926, 0x27182818
        .word   0x16180339, 0x14142135, 0x17320508, 0x22360679
