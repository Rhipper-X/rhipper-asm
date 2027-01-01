# The program: five results kept in memory, a pattern in the frame buffer the video interface
# is pointed at, and the results again as the console's text.
        .text
        .global main
main:
        addiu   $sp, $sp, -24
        sw      $ra, 20($sp)

        # The sum of the table, which another object has and works out.
        lui     $a0, %hi(table)
        addiu   $a0, $a0, %lo(table)
        jal     checksum
        addiu   $a1, $zero, 16          # in the delay slot: the table's words
        lui     $s0, %hi(results)
        addiu   $s0, $s0, %lo(results)
        sw      $v0, 0($s0)

        # A product.
        addiu   $t1, $zero, 1234
        addiu   $t2, $zero, 5678
        multu   $t1, $t2
        mflo    $t3
        sw      $t3, 4($s0)

        # A shift and an exclusive or.
        lui     $t1, 0x1234
        ori     $t1, $t1, 0x5678
        srl     $t1, $t1, 4
        xori    $t1, $t1, 0xffff
        sw      $t1, 8($s0)

        # The table's fourth word, through an address kept in the data.
        lui     $t1, %hi(pointer)
        lw      $t1, %lo(pointer)($t1)
        lw      $t1, 0($t1)
        sw      $t1, 12($s0)

        # A counter in the zeroed storage, counted up from the zero it starts at.
        lui     $t1, %hi(counter)
        lw      $t2, %lo(counter)($t1)
        addiu   $t2, $t2, 7
        sw      $t2, %lo(counter)($t1)
        sw      $t2, 16($s0)

        # The frame buffer at 1 MiB of RDRAM, 16 bits a pixel: a ramp of red along the first
        # line, and blue down the first 320 pixels of the second.
        lui     $t0, 0x8010
        addiu   $t1, $zero, 0
        addiu   $t2, $zero, 320
        addiu   $t4, $zero, 0x3f
row:
        andi    $t3, $t1, 31
        sll     $t3, $t3, 11
        ori     $t3, $t3, 1
        sh      $t3, 0($t0)
        sh      $t4, 640($t0)
        addiu   $t1, $t1, 1
        bne     $t1, $t2, row
        addiu   $t0, $t0, 2             # in the delay slot

        # The video interface: 16 bits, the buffer's address and width, and a picture of 320
        # by 240 scanned at its own size.
        lui     $t0, 0xa440
        addiu   $t1, $zero, 0x3202
        sw      $t1, 0x00($t0)
        lui     $t1, 0x0010
        sw      $t1, 0x04($t0)
        addiu   $t1, $zero, 320
        sw      $t1, 0x08($t0)
        lui     $t1, 0x006c
        ori     $t1, $t1, 0x02ec
        sw      $t1, 0x24($t0)
        lui     $t1, 0x0025
        ori     $t1, $t1, 0x01ff
        sw      $t1, 0x28($t0)
        addiu   $t1, $zero, 0x200
        sw      $t1, 0x30($t0)
        addiu   $t1, $zero, 0x400
        sw      $t1, 0x34($t0)

        # The results as they are in memory, through the development cartridge's text buffer.
        lui     $t0, 0xb3ff
        addiu   $t1, $zero, 5
copy:
        lw      $t2, 0($s0)
        sw      $t2, 0x20($t0)
        addiu   $s0, $s0, 4
        addiu   $t0, $t0, 4
        addiu   $t1, $t1, -1
        bnez    $t1, copy
        nop
        lui     $t0, 0xb3ff
        addiu   $t1, $zero, 20
        sw      $t1, 0x14($t0)

        lw      $ra, 20($sp)
        jr      $ra
        addiu   $sp, $sp, 24            # in the delay slot

        .data
        .global results
results:
        .space  20
pointer:
        .word   table+12

        .bss
counter:
        .space  4
