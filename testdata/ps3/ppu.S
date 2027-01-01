# Every instruction of the 64-bit PowerPC a program may use, each run on 32 sets of operands.
#
# A routine is one line (T) or several (R to `blr`): its kind (0 fixed-point, 1 float, 2 vector),
# its name, its instructions.
# Its operands come in r3, r4, r5 (and r6, which starts as r5), in f1, f2, f3 (f4 as f3) or in
# v1, v2, v3 (v4 as v3); its result is r6, f4 and r6, or v4, and the condition register with the
# exception register (fixed-point) or the vector status (vector). r7 is 256 bytes to use, r8 to
# r12 are free.
#
# For each routine the program writes its 32 records of 32 bytes to the second file, and its name
# in 24 bytes with a sum of the records in 8 to the first. `build.sh` builds it and writes what a
# reference processor makes of it.

    .set N, 32
    .set RECORD, 32

# A routine of several instructions: R, its lines, and `blr`.
.macro R kind, name
    .pushsection .table, "aw"
    .quad 91f, \kind
92: .ascii "\name"
    .space 24 - (. - 92b)
    .quad 0
    .popsection
91:
.endm

.macro T kind, name, body:vararg
    R \kind, \name
    \body
    blr
.endm

    .section .table, "aw"
table:

    .text
    .globl _start
_start:
    lis 31, table@ha
    addi 31, 31, table@l
    lis 7, scratch@ha
    addi 7, 7, scratch@l
routine:
    ld 27, 0(31)
    cmpdi 27, 0
    beq finished
    ld 26, 8(31)
    lis 30, records@ha
    addi 30, 30, records@l
    li 29, 0
each:
    mulli 20, 29, 7
    addi 20, 20, 3
    andi. 20, 20, 31
    mulli 21, 29, 13
    addi 21, 21, 5
    andi. 21, 21, 31
    # What a routine may leave in the bytes it uses is what the last one left: clear them.
    li 22, 0
    std 22, 0(7)
    std 22, 8(7)
    std 22, 16(7)
    std 22, 24(7)
    li 8, 0
    li 9, 0
    li 10, 0
    li 11, 0
    li 12, 0
    cmpdi 26, 1
    beq a_float
    bgt a_vector
    lis 28, ints@ha
    addi 28, 28, ints@l
    sldi 22, 29, 3
    ldx 3, 28, 22
    sldi 22, 20, 3
    ldx 4, 28, 22
    sldi 22, 21, 3
    ldx 5, 28, 22
    mr 6, 5
    andi. 22, 29, 1
    sldi 22, 22, 29
    mtxer 22
    li 22, 0
    mtcrf 0xff, 22
    mtctr 27
    bctrl
    std 6, 0(30)
    li 22, 0
    std 22, 8(30)
    mfcr 22
    stw 22, 16(30)
    mfxer 22
    stw 22, 20(30)
    li 22, 0
    std 22, 24(30)
    b stored
a_float:
    lis 28, doubles@ha
    addi 28, 28, doubles@l
    sldi 22, 29, 3
    lfdx 1, 28, 22
    sldi 22, 20, 3
    lfdx 2, 28, 22
    sldi 22, 21, 3
    lfdx 3, 28, 22
    fmr 4, 3
    lfd 0, 0(28)
    mtfsf 0xff, 0
    li 6, 0
    li 22, 0
    mtxer 22
    mtcrf 0xff, 22
    mtctr 27
    bctrl
    stfd 4, 0(30)
    std 6, 8(30)
    mfcr 22
    stw 22, 16(30)
    li 22, 0
    stw 22, 20(30)
    std 22, 24(30)
    b stored
a_vector:
    lis 28, vectors@ha
    addi 28, 28, vectors@l
    sldi 22, 29, 4
    lvx 1, 28, 22
    sldi 22, 20, 4
    lvx 2, 28, 22
    sldi 22, 21, 4
    lvx 3, 28, 22
    vor 4, 3, 3
    vxor 0, 0, 0
    mtvscr 0
    mulli 3, 29, 11
    li 6, 0
    li 22, 0
    mtxer 22
    mtcrf 0xff, 22
    mtctr 27
    bctrl
    li 22, 0
    stvx 4, 30, 22
    mfcr 22
    stw 22, 16(30)
    mfvscr 0
    li 22, 64
    stvx 0, 7, 22
    lwz 22, 76(7)
    stw 22, 20(30)
    std 6, 24(30)
stored:
    addi 30, 30, RECORD
    addi 29, 29, 1
    cmpdi 29, N
    blt each
    # The records to the second file.
    li 0, 4
    li 3, 2
    lis 4, records@ha
    addi 4, 4, records@l
    li 5, N * RECORD
    sc
    # Their sum: each byte into it, then times a prime.
    lis 25, 0xcbf2
    ori 25, 25, 0x9ce4
    sldi 25, 25, 32
    oris 25, 25, 0x8422
    ori 25, 25, 0x2325
    li 24, 0x100
    sldi 24, 24, 32
    ori 24, 24, 0x1b3
    lis 4, records@ha
    addi 4, 4, records@l
    li 22, N * RECORD
    mtctr 22
summing:
    lbz 23, 0(4)
    addi 4, 4, 1
    xor 25, 25, 23
    mulld 25, 25, 24
    bdnz summing
    std 25, 40(31)
    li 0, 4
    li 3, 1
    addi 4, 31, 16
    li 5, 32
    sc
    lis 7, scratch@ha
    addi 7, 7, scratch@l
    addi 31, 31, 48
    b routine
finished:
    li 0, 1
    li 3, 0
    sc

# --- fixed-point -------------------------------------------------------------------------------

T 0, add, add 6, 3, 4
T 0, add., add. 6, 3, 4
T 0, addo, addo 6, 3, 4
T 0, addo., addo. 6, 3, 4
T 0, addc, addc 6, 3, 4
T 0, addc., addc. 6, 3, 4
T 0, addco, addco 6, 3, 4
T 0, adde, adde 6, 3, 4
T 0, adde., adde. 6, 3, 4
T 0, addeo, addeo 6, 3, 4
T 0, addze, addze 6, 3
T 0, addzeo., addzeo. 6, 3
T 0, addme, addme 6, 3
T 0, addmeo, addmeo 6, 3
T 0, subf, subf 6, 3, 4
T 0, subf., subf. 6, 3, 4
T 0, subfo., subfo. 6, 3, 4
T 0, subfc, subfc 6, 3, 4
T 0, subfco, subfco 6, 3, 4
T 0, subfe, subfe 6, 3, 4
T 0, subfeo., subfeo. 6, 3, 4
T 0, subfze, subfze 6, 3
T 0, subfzeo, subfzeo 6, 3
T 0, subfme, subfme 6, 3
T 0, subfmeo, subfmeo 6, 3
T 0, neg, neg 6, 3
T 0, neg., neg. 6, 3
T 0, nego., nego. 6, 3
T 0, mullw, mullw 6, 3, 4
T 0, mullw., mullw. 6, 3, 4
T 0, mullwo., mullwo. 6, 3, 4
T 0, mulld, mulld 6, 3, 4
T 0, mulld., mulld. 6, 3, 4
T 0, mulldo., mulldo. 6, 3, 4
R 0, mulhw
    mulhw 6, 3, 4
    extsw 6, 6
    blr
R 0, mulhwu
    mulhwu 6, 3, 4
    extsw 6, 6
    blr
T 0, mulhd, mulhd 6, 3, 4
T 0, mulhd., mulhd. 6, 3, 4
T 0, mulhdu, mulhdu 6, 3, 4
# A division by nothing, or of the least number by minus one, leaves what each processor likes.
R 0, divw
    andi. 8, 4, 0x7ff0
    ori 8, 8, 3
    divw 6, 3, 8
    extsw 6, 6
    blr
R 0, divw_minus
    andi. 8, 4, 0x7ff0
    ori 8, 8, 3
    neg 8, 8
    divw 6, 3, 8
    extsw 6, 6
    blr
R 0, divwu
    ori 8, 4, 3
    divwu 6, 3, 8
    extsw 6, 6
    blr
R 0, divwo.
    andi. 8, 4, 0x7ff0
    ori 8, 8, 3
    divwo. 6, 3, 8
    extsw 6, 6
    blr
R 0, divd
    rldicl 8, 4, 0, 1
    ori 8, 8, 2
    divd 6, 3, 8
    blr
R 0, divd_minus
    rldicl 8, 4, 0, 1
    ori 8, 8, 2
    neg 8, 8
    divd 6, 3, 8
    blr
R 0, divd.
    rldicl 8, 4, 0, 1
    ori 8, 8, 2
    divd. 6, 3, 8
    blr
R 0, divdu
    ori 8, 4, 1
    divdu 6, 3, 8
    blr
R 0, divdo
    rldicl 8, 4, 0, 1
    ori 8, 8, 2
    divdo 6, 3, 8
    blr
T 0, addi, addi 6, 3, 0x1234
T 0, addi_minus, addi 6, 3, -0x8000
T 0, li, li 6, -7
T 0, addis, addis 6, 3, -0x1234
T 0, lis, lis 6, 0x7fff
T 0, addic, addic 6, 3, -1
T 0, addic_plus, addic 6, 3, 0x7fff
T 0, addic., addic. 6, 3, 1
T 0, subfic, subfic 6, 3, 0x10
T 0, subfic_minus, subfic 6, 3, -1
T 0, mulli, mulli 6, 3, -300
T 0, ori, ori 6, 3, 0xf00f
T 0, oris, oris 6, 3, 0xf00f
T 0, xori, xori 6, 3, 0xffff
T 0, xoris, xoris 6, 3, 0x8001
T 0, andi., andi. 6, 3, 0xff0f
T 0, andis., andis. 6, 3, 0x80ff
T 0, and, and 6, 3, 4
T 0, and., and. 6, 3, 4
T 0, or, or 6, 3, 4
T 0, or., or. 6, 3, 4
T 0, xor, xor 6, 3, 4
T 0, xor., xor. 6, 3, 4
T 0, nand, nand 6, 3, 4
T 0, nor, nor 6, 3, 4
T 0, nor., nor. 6, 3, 4
T 0, eqv, eqv 6, 3, 4
T 0, andc, andc 6, 3, 4
T 0, orc, orc 6, 3, 4
T 0, extsb, extsb 6, 3
T 0, extsb., extsb. 6, 3
T 0, extsh, extsh 6, 3
T 0, extsh., extsh. 6, 3
T 0, extsw, extsw 6, 3
T 0, extsw., extsw. 6, 3
T 0, cntlzw, cntlzw 6, 3
T 0, cntlzw., cntlzw. 6, 3
T 0, cntlzd, cntlzd 6, 3
T 0, slw, slw 6, 3, 4
T 0, slw., slw. 6, 3, 4
T 0, srw, srw 6, 3, 4
T 0, srw., srw. 6, 3, 4
T 0, sraw, sraw 6, 3, 4
T 0, sraw., sraw. 6, 3, 4
T 0, sld, sld 6, 3, 4
T 0, sld., sld. 6, 3, 4
T 0, srd, srd 6, 3, 4
T 0, srad, srad 6, 3, 4
T 0, srad., srad. 6, 3, 4
T 0, srawi_0, srawi 6, 3, 0
T 0, srawi_1, srawi 6, 3, 1
T 0, srawi_7., srawi. 6, 3, 7
T 0, srawi_31, srawi 6, 3, 31
T 0, sradi_0, sradi 6, 3, 0
T 0, sradi_1, sradi 6, 3, 1
T 0, sradi_33., sradi. 6, 3, 33
T 0, sradi_63, sradi 6, 3, 63
T 0, rlwinm_a, rlwinm 6, 3, 5, 8, 27
T 0, rlwinm_b., rlwinm. 6, 3, 0, 0, 31
T 0, rlwinm_round, rlwinm 6, 3, 13, 28, 3
T 0, rlwinm_high, rlwinm 6, 3, 31, 0, 0
T 0, rlwinm_one, rlwinm 6, 3, 1, 31, 31
T 0, rlwnm, rlwnm 6, 3, 4, 4, 19
T 0, rlwnm_round., rlwnm. 6, 3, 4, 20, 10
T 0, rlwimi, rlwimi 6, 3, 8, 8, 15
T 0, rlwimi_round., rlwimi. 6, 3, 24, 30, 1
T 0, rldicl, rldicl 6, 3, 13, 20
T 0, rldicl_0., rldicl. 6, 3, 0, 32
T 0, rldicl_63, rldicl 6, 3, 63, 1
T 0, rldicr, rldicr 6, 3, 40, 23
T 0, rldicr_32., rldicr. 6, 3, 32, 31
T 0, rldic, rldic 6, 3, 7, 40
T 0, rldic_round, rldic 6, 3, 50, 30
T 0, rldimi, rldimi 6, 3, 16, 32
T 0, rldimi_high., rldimi. 6, 3, 48, 0
T 0, rldcl, rldcl 6, 3, 4, 17
T 0, rldcl., rldcl. 6, 3, 4, 60
T 0, rldcr, rldcr 6, 3, 4, 45
T 0, cmpw, cmpw 3, 3, 4
T 0, cmpd, cmpd 0, 3, 4
T 0, cmplw, cmplw 7, 3, 4
T 0, cmpld, cmpld 5, 3, 4
T 0, cmpwi, cmpwi 2, 3, -1
T 0, cmpdi, cmpdi 1, 3, 0x7fff
T 0, cmplwi, cmplwi 4, 3, 0xffff
T 0, cmpldi, cmpldi 6, 3, 0x8000
T 0, mtcrf_all, mtcrf 0xff, 3
R 0, mtcrf_some
    mtcrf 0xff, 4
    mtcrf 0x5a, 3
    blr
R 0, mtocrf
    mtcrf 0xff, 4
    mtocrf 0x08, 3
    blr
R 0, mfcr
    mtcrf 0xff, 3
    mfcr 6
    blr
R 0, crand
    mtcrf 0xff, 3
    crand 1, 9, 30
    blr
R 0, cror
    mtcrf 0xff, 3
    cror 31, 0, 17
    blr
R 0, crxor
    mtcrf 0xff, 3
    crxor 6, 6, 6
    crxor 12, 3, 29
    blr
R 0, crnand
    mtcrf 0xff, 3
    crnand 0, 15, 16
    blr
R 0, crnor
    mtcrf 0xff, 3
    crnor 20, 21, 22
    blr
R 0, creqv
    mtcrf 0xff, 3
    creqv 9, 9, 9
    creqv 18, 1, 2
    blr
R 0, crandc
    mtcrf 0xff, 3
    crandc 7, 8, 24
    blr
R 0, crorc
    mtcrf 0xff, 3
    crorc 13, 14, 2
    blr
R 0, mcrf
    mtcrf 0xff, 3
    mcrf 2, 6
    mcrf 7, 0
    blr
R 0, mtxer
    rlwinm 8, 3, 0, 0, 2
    mtxer 8
    mfxer 6
    blr
R 0, mtlr
    mflr 9
    mtlr 3
    mflr 6
    mtlr 9
    blr
R 0, mtctr
    mtctr 3
    mfctr 6
    blr
R 0, branches
    li 6, 0
    cmpd 3, 4
    blt 1f
    ori 6, 6, 1
    1: bgt 2f
    ori 6, 6, 2
    2: beq 3f
    ori 6, 6, 4
    3: bne 4f
    ori 6, 6, 8
    4: ble 5f
    ori 6, 6, 16
    5: bge 6f
    ori 6, 6, 32
    6: nop
    blr
R 0, counted
    andi. 8, 3, 15
    addi 8, 8, 1
    mtctr 8
    li 6, 0
    1: addi 6, 6, 3
    bdnz 1b
    blr
R 0, counted_zero
    li 8, 2
    mtctr 8
    li 6, 0
    cmpd 3, 4
    1: addi 6, 6, 1
    bdzt 2, 2f
    addi 6, 6, 16
    bdnzf 0, 1b
    2: mfctr 9
    add 6, 6, 9
    blr
R 0, linked
    mflr 9
    bl 1f
    addi 6, 6, 64
    b 2f
    1: mflr 6
    subf 6, 27, 6
    blr
    2: mtlr 9
    blr
R 0, to_counter
    mflr 9
    lis 8, 1f@ha
    addi 8, 8, 1f@l
    mtctr 8
    cmpd 3, 4
    li 6, 1
    bgectr
    li 6, 2
    1: mtlr 9
    blr
R 0, store_load_b
    stb 3, 3(7)
    lbz 6, 3(7)
    blr
R 0, store_load_h
    sth 3, 6(7)
    lhz 6, 6(7)
    blr
R 0, load_algebraic
    sth 3, 2(7)
    lha 6, 2(7)
    blr
R 0, store_load_w
    stw 3, 12(7)
    lwz 6, 12(7)
    blr
R 0, load_word_alg
    stw 3, 4(7)
    lwa 6, 4(7)
    blr
R 0, store_load_d
    std 3, 16(7)
    ld 6, 16(7)
    blr
R 0, parts
    std 3, 0(7)
    lbz 6, 1(7)
    lhz 8, 2(7)
    add 6, 6, 8
    lwz 8, 4(7)
    add 6, 6, 8
    lha 8, 6(7)
    add 6, 6, 8
    blr
R 0, by_index
    li 8, 24
    stdx 3, 7, 8
    li 9, 28
    lwzx 6, 7, 9
    lhzx 10, 7, 8
    add 6, 6, 10
    lbzx 10, 7, 9
    add 6, 6, 10
    lhax 10, 7, 9
    add 6, 6, 10
    lwax 10, 7, 8
    add 6, 6, 10
    ldx 10, 7, 8
    xor 6, 6, 10
    blr
R 0, stores_by_index
    li 8, 5
    stbx 3, 7, 8
    li 8, 10
    sthx 4, 7, 8
    li 8, 12
    stwx 5, 7, 8
    ld 6, 0(7)
    ld 9, 8(7)
    xor 6, 6, 9
    blr
R 0, with_update
    mr 8, 7
    stwu 3, 4(8)
    stbu 4, 5(8)
    sthu 5, 1(8)
    stdu 3, 8(8)
    subf 6, 7, 8
    ld 9, 8(7)
    add 6, 6, 9
    ld 9, 16(7)
    xor 6, 6, 9
    blr
R 0, loads_update
    std 3, 0(7)
    std 4, 8(7)
    mr 8, 7
    lbzu 6, 1(8)
    lhzu 9, 1(8)
    add 6, 6, 9
    lhau 9, 2(8)
    add 6, 6, 9
    lwzu 9, 4(8)
    add 6, 6, 9
    ldu 9, 0(8)
    add 6, 6, 9
    subf 9, 7, 8
    add 6, 6, 9
    blr
R 0, update_by_index
    std 3, 8(7)
    mr 8, 7
    li 9, 8
    lwzux 6, 8, 9
    li 9, 1
    lbzux 10, 8, 9
    add 6, 6, 10
    lhzux 10, 8, 9
    add 6, 6, 10
    lhaux 10, 8, 9
    add 6, 6, 10
    li 9, -3
    lwaux 10, 8, 9
    add 6, 6, 10
    ldux 10, 8, 9
    add 6, 6, 10
    subf 10, 7, 8
    add 6, 6, 10
    blr
R 0, stores_update_x
    mr 8, 7
    li 9, 8
    stdux 3, 8, 9
    stwux 4, 8, 9
    li 9, 3
    stbux 5, 8, 9
    sthux 3, 8, 9
    subf 6, 7, 8
    ld 9, 8(7)
    add 6, 6, 9
    ld 9, 16(7)
    xor 6, 6, 9
    ld 9, 24(7)
    xor 6, 6, 9
    blr
R 0, reversed
    std 3, 0(7)
    li 8, 2
    lwbrx 6, 7, 8
    lhbrx 9, 7, 8
    add 6, 6, 9
    li 8, 16
    stwbrx 4, 7, 8
    li 8, 22
    sthbrx 4, 7, 8
    ld 9, 16(7)
    xor 6, 6, 9
    blr
R 0, many
    mr 8, 29
    mr 9, 30
    mr 10, 31
    std 3, 0(7)
    std 4, 8(7)
    std 5, 16(7)
    lmw 29, 4(7)
    add 6, 29, 30
    rldicl 11, 31, 7, 0
    xor 6, 6, 11
    mr 29, 3
    mr 30, 4
    mr 31, 5
    stmw 29, 32(7)
    ld 11, 32(7)
    xor 6, 6, 11
    lwz 11, 40(7)
    add 6, 6, 11
    mr 29, 8
    mr 30, 9
    mr 31, 10
    blr
R 0, reserved_word
    stw 4, 8(7)
    li 8, 8
    lwarx 9, 7, 8
    add 9, 9, 3
    stwcx. 9, 7, 8
    lwz 6, 8(7)
    blr
R 0, reserved_double
    std 4, 16(7)
    li 8, 16
    ldarx 9, 7, 8
    xor 9, 9, 3
    stdcx. 9, 7, 8
    ld 6, 16(7)
    blr
# The reference clears 32 bytes and the console 128: these are within both.
R 0, cleared
    li 8, -1
    std 8, 192(7)
    std 8, 216(7)
    li 8, 200
    dcbz 7, 8
    ld 6, 192(7)
    ld 9, 216(7)
    add 6, 6, 9
    blr
R 0, hints
    li 8, 0
    dcbt 7, 8
    dcbtst 7, 8
    dcbst 7, 8
    dcbf 7, 8
    icbi 7, 8
    sync
    isync
    eieio
    mr 6, 3
    blr
R 0, to_float_unit
    std 3, 0(7)
    lfd 5, 0(7)
    stfd 5, 8(7)
    ld 6, 8(7)
    blr

# --- float -------------------------------------------------------------------------------------

T 1, fadd, fadd 4, 1, 2
T 1, fsub, fsub 4, 1, 2
T 1, fmul, fmul 4, 1, 2
T 1, fdiv, fdiv 4, 1, 2
T 1, fmadd, fmadd 4, 1, 2, 3
T 1, fmsub, fmsub 4, 1, 2, 3
T 1, fnmadd, fnmadd 4, 1, 2, 3
T 1, fnmsub, fnmsub 4, 1, 2, 3
T 1, fsqrt, fsqrt 4, 1
T 1, fsel, fsel 4, 1, 2, 3
R 1, fadds
    frsp 5, 1
    frsp 6, 2
    fadds 4, 5, 6
    blr
R 1, fsubs
    frsp 5, 1
    frsp 6, 2
    fsubs 4, 5, 6
    blr
R 1, fmuls
    frsp 5, 1
    frsp 6, 2
    fmuls 4, 5, 6
    blr
R 1, fdivs
    frsp 5, 1
    frsp 6, 2
    fdivs 4, 5, 6
    blr
R 1, fsqrts
    frsp 5, 1
    fsqrts 4, 5
    blr
R 1, fmadds
    frsp 5, 1
    frsp 6, 2
    frsp 7, 3
    fmadds 4, 5, 6, 7
    blr
R 1, fmsubs
    frsp 5, 1
    frsp 6, 2
    frsp 7, 3
    fmsubs 4, 5, 6, 7
    blr
R 1, fnmadds
    frsp 5, 1
    frsp 6, 2
    frsp 7, 3
    fnmadds 4, 5, 6, 7
    blr
R 1, fnmsubs
    frsp 5, 1
    frsp 6, 2
    frsp 7, 3
    fnmsubs 4, 5, 6, 7
    blr
T 1, frsp, frsp 4, 1
T 1, fneg, fneg 4, 1
T 1, fabs, fabs 4, 1
T 1, fnabs, fnabs 4, 1
T 1, fmr, fmr 4, 1
T 1, fcmpu, fcmpu 2, 1, 2
T 1, fcmpo, fcmpo 7, 1, 2
R 1, fctiw
    fctiw 5, 1
    stfiwx 5, 0, 7
    lwa 6, 0(7)
    blr
R 1, fctiwz
    fctiwz 5, 1
    stfiwx 5, 0, 7
    lwa 6, 0(7)
    blr
R 1, fctiw_up
    mtfsfi 7, 2
    fctiw 5, 1
    stfiwx 5, 0, 7
    lwa 6, 0(7)
    blr
R 1, fctiw_down
    mtfsfi 7, 3
    fctiw 5, 1
    stfiwx 5, 0, 7
    lwa 6, 0(7)
    blr
R 1, fctiw_zero
    mtfsfi 7, 1
    fctiw 5, 1
    stfiwx 5, 0, 7
    lwa 6, 0(7)
    blr
T 1, fctid, fctid 4, 1
T 1, fctidz, fctidz 4, 1
R 1, fctid_up
    mtfsfi 7, 2
    fctid 4, 1
    blr
R 1, fctid_down
    mtfsfi 7, 3
    fctid 4, 1
    blr
R 1, fcfid
    stfd 1, 0(7)
    ld 6, 0(7)
    fcfid 4, 1
    blr
R 1, single_kept
    frsp 5, 1
    stfs 5, 0(7)
    lwz 6, 0(7)
    lfs 4, 0(7)
    blr
R 1, single_by_index
    frsp 5, 1
    li 8, 4
    stfsx 5, 7, 8
    lfsx 4, 7, 8
    lwz 6, 4(7)
    blr
R 1, double_by_index
    li 8, 8
    stfdx 1, 7, 8
    lfdx 4, 7, 8
    ld 6, 8(7)
    blr
R 1, float_update
    mr 8, 7
    stfdu 1, 8(8)
    frsp 5, 2
    stfsu 5, 8(8)
    lfs 4, 16(7)
    ld 6, 8(7)
    subf 9, 7, 8
    add 6, 6, 9
    blr
R 1, float_update_x
    mr 8, 7
    li 9, 8
    stfdux 1, 8, 9
    frsp 5, 2
    stfsux 5, 8, 9
    mr 8, 7
    lfdux 4, 8, 9
    lfsux 5, 8, 9
    fadd 4, 4, 5
    subf 6, 7, 8
    blr
R 1, float_loads_update
    stfd 1, 8(7)
    mr 8, 7
    lfdu 4, 8(8)
    frsp 5, 2
    stfs 5, 16(7)
    lfsu 5, 8(8)
    fsub 4, 4, 5
    subf 6, 7, 8
    blr
# The reference makes a half of the estimate of one over nothing, the console an infinity.
R 1, fres
    frsp 5, 1
    fcmpu 0, 5, 0
    beq 1f
    fres 4, 5
1:
    blr
T 1, frsqrte, frsqrte 4, 1

# --- vector ------------------------------------------------------------------------------------

T 2, vaddubm, vaddubm 4, 1, 2
T 2, vadduhm, vadduhm 4, 1, 2
T 2, vadduwm, vadduwm 4, 1, 2
T 2, vaddcuw, vaddcuw 4, 1, 2
T 2, vaddubs, vaddubs 4, 1, 2
T 2, vadduhs, vadduhs 4, 1, 2
T 2, vadduws, vadduws 4, 1, 2
T 2, vaddsbs, vaddsbs 4, 1, 2
T 2, vaddshs, vaddshs 4, 1, 2
T 2, vaddsws, vaddsws 4, 1, 2
T 2, vsububm, vsububm 4, 1, 2
T 2, vsubuhm, vsubuhm 4, 1, 2
T 2, vsubuwm, vsubuwm 4, 1, 2
T 2, vsubcuw, vsubcuw 4, 1, 2
T 2, vsububs, vsububs 4, 1, 2
T 2, vsubuhs, vsubuhs 4, 1, 2
T 2, vsubuws, vsubuws 4, 1, 2
T 2, vsubsbs, vsubsbs 4, 1, 2
T 2, vsubshs, vsubshs 4, 1, 2
T 2, vsubsws, vsubsws 4, 1, 2
T 2, vmaxub, vmaxub 4, 1, 2
T 2, vmaxuh, vmaxuh 4, 1, 2
T 2, vmaxuw, vmaxuw 4, 1, 2
T 2, vmaxsb, vmaxsb 4, 1, 2
T 2, vmaxsh, vmaxsh 4, 1, 2
T 2, vmaxsw, vmaxsw 4, 1, 2
T 2, vminub, vminub 4, 1, 2
T 2, vminuh, vminuh 4, 1, 2
T 2, vminuw, vminuw 4, 1, 2
T 2, vminsb, vminsb 4, 1, 2
T 2, vminsh, vminsh 4, 1, 2
T 2, vminsw, vminsw 4, 1, 2
T 2, vavgub, vavgub 4, 1, 2
T 2, vavguh, vavguh 4, 1, 2
T 2, vavguw, vavguw 4, 1, 2
T 2, vavgsb, vavgsb 4, 1, 2
T 2, vavgsh, vavgsh 4, 1, 2
T 2, vavgsw, vavgsw 4, 1, 2
T 2, vrlb, vrlb 4, 1, 2
T 2, vrlh, vrlh 4, 1, 2
T 2, vrlw, vrlw 4, 1, 2
T 2, vslb, vslb 4, 1, 2
T 2, vslh, vslh 4, 1, 2
T 2, vslw, vslw 4, 1, 2
T 2, vsrb, vsrb 4, 1, 2
T 2, vsrh, vsrh 4, 1, 2
T 2, vsrw, vsrw 4, 1, 2
T 2, vsrab, vsrab 4, 1, 2
T 2, vsrah, vsrah 4, 1, 2
T 2, vsraw, vsraw 4, 1, 2
# The whole register shifts by the count every byte of the other repeats.
R 2, vsl
    vspltb 5, 2, 15
    vsl 4, 1, 5
    blr
R 2, vsr
    vspltb 5, 2, 15
    vsr 4, 1, 5
    blr
T 2, vslo, vslo 4, 1, 2
T 2, vsro, vsro 4, 1, 2
T 2, vand, vand 4, 1, 2
T 2, vandc, vandc 4, 1, 2
T 2, vor, vor 4, 1, 2
T 2, vxor, vxor 4, 1, 2
T 2, vnor, vnor 4, 1, 2
R 2, status
    vspltish 5, 1
    vand 5, 1, 5
    mtvscr 5
    mfvscr 4
    blr
T 2, vmuloub, vmuloub 4, 1, 2
T 2, vmulouh, vmulouh 4, 1, 2
T 2, vmulosb, vmulosb 4, 1, 2
T 2, vmulosh, vmulosh 4, 1, 2
T 2, vmuleub, vmuleub 4, 1, 2
T 2, vmuleuh, vmuleuh 4, 1, 2
T 2, vmulesb, vmulesb 4, 1, 2
T 2, vmulesh, vmulesh 4, 1, 2
T 2, vsum4ubs, vsum4ubs 4, 1, 2
T 2, vsum4sbs, vsum4sbs 4, 1, 2
T 2, vsum4shs, vsum4shs 4, 1, 2
T 2, vsum2sws, vsum2sws 4, 1, 2
T 2, vsumsws, vsumsws 4, 1, 2
T 2, vmhaddshs, vmhaddshs 4, 1, 2, 3
T 2, vmhraddshs, vmhraddshs 4, 1, 2, 3
T 2, vmladduhm, vmladduhm 4, 1, 2, 3
T 2, vmsumubm, vmsumubm 4, 1, 2, 3
T 2, vmsummbm, vmsummbm 4, 1, 2, 3
T 2, vmsumuhm, vmsumuhm 4, 1, 2, 3
T 2, vmsumuhs, vmsumuhs 4, 1, 2, 3
T 2, vmsumshm, vmsumshm 4, 1, 2, 3
T 2, vmsumshs, vmsumshs 4, 1, 2, 3
T 2, vsel, vsel 4, 1, 2, 3
T 2, vperm, vperm 4, 1, 2, 3
T 2, vsldoi_0, vsldoi 4, 1, 2, 0
T 2, vsldoi_5, vsldoi 4, 1, 2, 5
T 2, vsldoi_15, vsldoi 4, 1, 2, 15
T 2, vmrghb, vmrghb 4, 1, 2
T 2, vmrghh, vmrghh 4, 1, 2
T 2, vmrghw, vmrghw 4, 1, 2
T 2, vmrglb, vmrglb 4, 1, 2
T 2, vmrglh, vmrglh 4, 1, 2
T 2, vmrglw, vmrglw 4, 1, 2
T 2, vspltb, vspltb 4, 1, 11
T 2, vsplth, vsplth 4, 1, 6
T 2, vspltw, vspltw 4, 1, 2
T 2, vspltisb, vspltisb 4, -9
T 2, vspltish, vspltish 4, 15
T 2, vspltisw, vspltisw 4, -16
T 2, vpkuhum, vpkuhum 4, 1, 2
T 2, vpkuwum, vpkuwum 4, 1, 2
T 2, vpkuhus, vpkuhus 4, 1, 2
T 2, vpkuwus, vpkuwus 4, 1, 2
T 2, vpkshus, vpkshus 4, 1, 2
T 2, vpkswus, vpkswus 4, 1, 2
T 2, vpkshss, vpkshss 4, 1, 2
T 2, vpkswss, vpkswss 4, 1, 2
T 2, vpkpx, vpkpx 4, 1, 2
T 2, vupkhsb, vupkhsb 4, 1
T 2, vupkhsh, vupkhsh 4, 1
T 2, vupklsb, vupklsb 4, 1
T 2, vupklsh, vupklsh 4, 1
T 2, vupkhpx, vupkhpx 4, 1
T 2, vupklpx, vupklpx 4, 1
T 2, vcmpequb, vcmpequb 4, 1, 2
T 2, vcmpequb., vcmpequb. 4, 1, 2
T 2, vcmpequb_same., vcmpequb. 4, 1, 1
T 2, vcmpequh., vcmpequh. 4, 1, 2
T 2, vcmpequw., vcmpequw. 4, 1, 2
T 2, vcmpgtub., vcmpgtub. 4, 1, 2
T 2, vcmpgtuh., vcmpgtuh. 4, 1, 2
T 2, vcmpgtuw, vcmpgtuw 4, 1, 2
T 2, vcmpgtsb., vcmpgtsb. 4, 1, 2
T 2, vcmpgtsh, vcmpgtsh 4, 1, 2
T 2, vcmpgtsw., vcmpgtsw. 4, 1, 2
T 2, vcmpeqfp., vcmpeqfp. 4, 1, 2
T 2, vcmpgefp., vcmpgefp. 4, 1, 2
T 2, vcmpgtfp., vcmpgtfp. 4, 1, 2
T 2, vcmpbfp., vcmpbfp. 4, 1, 2
T 2, vaddfp, vaddfp 4, 1, 2
T 2, vsubfp, vsubfp 4, 1, 2
T 2, vmaddfp, vmaddfp 4, 1, 2, 3
T 2, vnmsubfp, vnmsubfp 4, 1, 2, 3
T 2, vmaxfp, vmaxfp 4, 1, 2
T 2, vminfp, vminfp 4, 1, 2
T 2, vrefp, vrefp 4, 1
T 2, vrsqrtefp, vrsqrtefp 4, 1
T 2, vrfin, vrfin 4, 1
T 2, vrfiz, vrfiz 4, 1
T 2, vrfip, vrfip 4, 1
T 2, vrfim, vrfim 4, 1
T 2, vcfux_0, vcfux 4, 1, 0
T 2, vcfux_7, vcfux 4, 1, 7
T 2, vcfsx_0, vcfsx 4, 1, 0
T 2, vcfsx_31, vcfsx 4, 1, 31
T 2, vctuxs_0, vctuxs 4, 1, 0
T 2, vctuxs_9, vctuxs 4, 1, 9
T 2, vctsxs_0, vctsxs 4, 1, 0
T 2, vctsxs_20, vctsxs 4, 1, 20
T 2, lvsl, lvsl 4, 7, 3
T 2, lvsr, lvsr 4, 7, 3
R 2, stored_whole
    li 8, 32
    stvx 1, 7, 8
    li 8, 41
    lvx 4, 7, 8
    blr
R 2, stored_last
    li 8, 32
    stvxl 2, 7, 8
    lvxl 4, 7, 8
    blr
R 2, stored_byte
    andi. 8, 3, 15
    stvebx 1, 7, 8
    li 8, 0
    lvx 4, 7, 8
    blr
R 2, stored_half
    andi. 8, 3, 15
    stvehx 1, 7, 8
    li 8, 0
    lvx 4, 7, 8
    blr
R 2, stored_word
    andi. 8, 3, 15
    stvewx 1, 7, 8
    li 8, 0
    lvx 4, 7, 8
    blr

    .section .table, "aw"
    .quad 0, 0

    .data
    .balign 8
ints:
    .quad 0, 1, -1, 2, 0x7fffffff, 0x80000000, 0xffffffff, 0x100000000
    .quad 0x7fffffffffffffff, 0x8000000000000000, 0x123456789abcdef0, 0xfedcba9876543210
    .quad 0x00000000ffff0000, 0xffffffff80000000, 0x5555555555555555, 0xaaaaaaaaaaaaaaaa
    .quad 3, 31, 32, 63, 64, 65, 0x8000, 0x7fff
    .quad 0xffff, 0x10000, -2, 0x00ff00ff00ff00ff
    .quad 0x0123456700000000, 0xdeadbeefcafef00d, 0x0000000080000001, 0x7fffffff00000001
doubles:
    .quad 0x0000000000000000, 0x8000000000000000, 0x3ff0000000000000, 0xbff0000000000000
    .quad 0x3ff8000000000000, 0xc004000000000000, 0x3fb999999999999a, 0x400921fb54442d18
    .quad 0x7e37e43c8800759c, 0xfe37e43c8800759c, 0x01a56e1fc2f8f359, 0x0000000000000001
    .quad 0x7ff0000000000000, 0xfff0000000000000, 0x7ff8000000000000, 0x7ff0000000000001
    .quad 0x41dfffffffc00000, 0x41e0000000100000, 0xc1e0000000200000, 0x43e0222da6d0d3a7
    .quad 0xc3e0222da6d0d3a7, 0x3fe0000000000000, 0x4004000000000000, 0xbfe0000000000000
    .quad 0x4170000000000000, 0x4170000010000000, 0x4202a05f20000000, 0x40fe240c9fbe76c9
    .quad 0xc01d000000000000, 0x4010000000000000, 0x3ddb7cdfd9d7bdbb, 0x47efffffe0000000
    .balign 16
vectors:
    .long 0x00010203, 0x04050607, 0x08090a0b, 0x0c0d0e0f
    .long 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff
    .long 0x00000000, 0x00000000, 0x00000000, 0x00000000
    .long 0x7f7f7f7f, 0x80808080, 0x7fff8000, 0x7fffffff
    .long 0x80000000, 0x00000001, 0xfffffffe, 0x80000001
    .long 0x01020408, 0x10204080, 0xfefdfbf7, 0xefdfbf7f
    .long 0x3f800000, 0xbf800000, 0x40200000, 0xc0200000
    .long 0x7f800000, 0xff800000, 0x7fc00000, 0x00000000
    .long 0x4f000000, 0xcf000000, 0x4f800000, 0x4effffff
    .long 0x3f000000, 0x3fc00000, 0x40200000, 0xbfc00000
    .long 0x1f1e1d1c, 0x1b1a1918, 0x17161514, 0x13121110
    .long 0x12345678, 0x9abcdef0, 0x0fedcba9, 0x87654321
    .long 0x00ff00ff, 0xff00ff00, 0x0000ffff, 0xffff0000
    .long 0x55555555, 0xaaaaaaaa, 0x33333333, 0xcccccccc
    .long 0x00000007, 0x0000001f, 0x00000020, 0x0000003f
    .long 0x80008000, 0x7fff7fff, 0x00010001, 0xffffffff
    .long 0x42f6e979, 0xc2f6e979, 0x3dcccccd, 0x461c4000
    .long 0x00800000, 0x00000001, 0x80000000, 0x7f7fffff
    .long 0x40490fdb, 0x402df854, 0x3eaaaaab, 0x41200000
    .long 0x3fffffff, 0x40000000, 0xc0000001, 0x3effffff
    .long 0x41bc0000, 0xc1bc0000, 0x4b000000, 0x4b000001
    .long 0x7fa00000, 0x3f800000, 0xffc00000, 0xbf800000
    .long 0x10111213, 0x00010203, 0x1c1d1e1f, 0x0f0e0d0c
    .long 0x04030201, 0x08070605, 0x0c0b0a09, 0x100f0e0d
    .long 0x7fffffff, 0x7fffffff, 0x7fffffff, 0x7fffffff
    .long 0x80000000, 0x80000000, 0x80000000, 0x80000000
    .long 0x00007fff, 0x00008000, 0xffff7fff, 0xffff8000
    .long 0x0000007f, 0x00000080, 0xffffff7f, 0xffffff80
    .long 0x7c1f83e0, 0x801f7c00, 0x00ffffff, 0xff000000
    .long 0x40a00000, 0x40e00000, 0x41100000, 0x3e800000
    .long 0xc0a00000, 0x3f19999a, 0xbf19999a, 0x3f400000
    .long 0xdeadbeef, 0xcafef00d, 0x01234567, 0x89abcdef

    .bss
    .balign 128
scratch:
    .space 256
records:
    .space N * RECORD
