//! ARM and Thumb against `ra-asm-arm64`'s decoders: a line assembles to a word the decoder reads
//! as the operation the line says, and the line printed for a decoded word assembles back to it.

// An instruction word reads as the disassembler prints it, without separators.
#![allow(clippy::unreadable_literal)]

use ra_asm_arm64::arm::decode as decode_arm;
use ra_asm_arm64::thumb::{Alu, Decoded, Offset, Op, Shift, Source, decode_raw};
use ra_asm_arm64::vfp::{self, Arith, Fp, Unary};
use ra_asm_as::{Cpu, Error, Object, Reloc, RelocKind, arm_text, assemble, assemble_source, thumb_text};

fn arm(text: &str, address: u64) -> u32 {
    assemble(Cpu::ARM, text, address).unwrap_or_else(|error| panic!("`{text}`: {error}"))
}

fn thumb(text: &str, address: u64) -> u32 {
    assemble(Cpu::THUMB, text, address).unwrap_or_else(|error| panic!("`{text}`: {error}"))
}

fn arm_op(text: &str) -> Op {
    decode_arm(arm(text, 0x8000), 0x8000).op
}

fn thumb_op(text: &str) -> Op {
    decode_raw(thumb(text, 0x8000), 0x8000, None).unwrap().op
}

/// The words the decoder's own tests read, each with the line that says it.
const ARM_WORDS: &[(u32, &str)] = &[
    (0x0081_0002, "addeq r0, r1, r2"),
    (0xe1b0_0061, "rrxs r0, r1"),
    (0xe151_0042, "cmp r1, r2, asr #32"),
    (0xe181_0312, "orr r0, r1, r2, lsl r3"),
    (0xe3a0_04ff, "mov r0, #0xff000000"),
    (0xe0e1_0002, "rsc r0, r1, r2"),
    (0xe000_0291, "mul r0, r1, r2"),
    (0xe081_0392, "umull r0, r1, r2, r3"),
    (0xe591_0004, "ldr r0, [r1, #4]"),
    (0xe411_0004, "ldr r0, [r1], #-4"),
    (0xe7f1_0102, "ldrb r0, [r1, r2, lsl #2]!"),
    (0xe711_0002, "ldr r0, [r1, -r2]"),
    (0xe1d1_00f2, "ldrsh r0, [r1, #2]"),
    (0xe92d_4010, "stmdb sp!, {r4, lr}"),
    (0xe8bd_8010, "ldmia sp!, {r4, pc}"),
    (0xe991_000c, "ldmib r1, {r2, r3}"),
    (0xe821_0004, "stmda r1!, {r2}"),
    (0xea00_0002, "b 0x8010"),
    (0x1aff_fffc, "bne 0x7ff8"),
    (0xeb00_0200, "bl 0x8808"),
    (0xe12f_ff1e, "bx lr"),
    (0x012f_ff1e, "bxeq lr"),
    (0xe12f_ff32, "blx r2"),
    (0xef00_0000, "svc #0x0"),
    (0xe28f_0010, "adr r0, 0x8018"),
    (0xe59f_0004, "ldr r0, [pc, #4]"),
    (0xe591_f000, "ldr pc, [r1]"),
    // The VFP unit's.
    (0xee31_0b02, "vadd.f64 d0, d1, d2"),
    (0xee30_0ac1, "vsub.f32 s0, s1, s2"),
    (0xee61_0ba2, "vmul.f64 d16, d17, d18"),
    (0xeec2_1a22, "vdiv.f32 s3, s4, s5"),
    (0xeeb1_0b41, "vneg.f64 d0, d1"),
    (0xeeb0_0b41, "vmov.f64 d0, d1"),
    (0xeeb1_0ae0, "vsqrt.f32 s0, s1"),
    (0xee01_0b02, "vmla.f64 d0, d1, d2"),
    (0xeeb4_0b41, "vcmp.f64 d0, d1"),
    (0xeeb5_0ac0, "vcmpe.f32 s0, #0"),
    (0xeeb7_0ac1, "vcvt.f64.f32 d0, s2"),
    (0xeeb7_0bc1, "vcvt.f32.f64 s0, d1"),
    (0xeeb8_0bc1, "vcvt.f64.s32 d0, s2"),
    (0xeeb8_0a60, "vcvt.f32.u32 s0, s1"),
    (0xeebd_0bc1, "vcvt.s32.f64 s0, d1"),
    (0xee00_1a10, "vmov s0, r1"),
    (0xee11_0a90, "vmov r0, s3"),
    (0xec43_2b11, "vmov d1, r2, r3"),
    (0xeef1_fa10, "vmrs apsr_nzcv, fpscr"),
    (0xed91_0b02, "vldr d0, [r1, #8]"),
    (0xed42_0a01, "vstr s1, [r2, #-4]"),
    (0xed2d_8b04, "vstmdb sp!, {d8-d9}"),
    (0xecbd_8b04, "vldmia sp!, {d8-d9}"),
    (0xec90_0b06, "vldmia r0, {d0-d2}"),
    (0xeeb7_0b00, "vmov.f64 d0, #1.0"),
    (0xeeb8_0a00, "vmov.f32 s0, #-2.0"),
    (0xeeb6_1b00, "vmov.f64 d1, #0.5"),
];

#[test]
fn the_decoder_s_words_both_ways() {
    for &(word, text) in ARM_WORDS {
        assert_eq!(arm(text, 0x8000), word, "{text}");
        assert_eq!(arm_text(word, 0x8000).as_deref(), Some(text), "{word:08x}");
    }
}

#[test]
fn a_line_is_the_operation_it_says() {
    let reg = |rm| Source::Reg { rm, shift: Shift::Lsl, amount: 0 };
    assert_eq!(
        arm_op("adds r0, r1, r2, lsl #3"),
        Op::Alu { op: Alu::Add, s: true, rd: 0, rn: 1, src: Source::Reg { rm: 2, shift: Shift::Lsl, amount: 3 } }
    );
    // Two operands: the target is the first source.
    assert_eq!(arm_op("add r0, r1"), Op::Alu { op: Alu::Add, s: false, rd: 0, rn: 0, src: reg(1) });
    assert_eq!(
        arm_op("add r0, r1, lsl #2"),
        Op::Alu { op: Alu::Add, s: false, rd: 0, rn: 0, src: Source::Reg { rm: 1, shift: Shift::Lsl, amount: 2 } }
    );
    // The shifts' own names, and the older way to write them.
    assert_eq!(arm("lsl r0, r1, #3", 0), arm("mov r0, r1, lsl #3", 0));
    assert_eq!(arm("asrs r0, r1, r2", 0), arm("movs r0, r1, asr r2", 0));
    assert_eq!(arm("rrx r0, r1", 0), arm("mov r0, r1, rrx", 0));
    assert_eq!(
        arm_op("lsr r0, r1, #32"),
        Op::Alu { op: Alu::Mov, s: false, rd: 0, rn: 0, src: Source::Reg { rm: 1, shift: Shift::Lsr, amount: 32 } }
    );
    // A constant the instruction cannot hold goes to the other of its pair.
    assert_eq!(arm_op("mov r0, #-1"), Op::Alu { op: Alu::Mvn, s: false, rd: 0, rn: 0, src: Source::Imm { value: 0, carry: None } });
    assert_eq!(arm_op("add r0, r1, #-4"), Op::Alu { op: Alu::Sub, s: false, rd: 0, rn: 1, src: Source::Imm { value: 4, carry: None } });
    assert_eq!(arm_op("cmp r0, #-1"), Op::Alu { op: Alu::Cmn, s: true, rd: 0, rn: 0, src: Source::Imm { value: 1, carry: None } });
    assert_eq!(
        arm_op("and r0, r0, #0xffffff00"),
        Op::Alu { op: Alu::Bic, s: false, rd: 0, rn: 0, src: Source::Imm { value: 0xff, carry: None } }
    );
    // The rotation written out: four by thirty, which leaves the carry clear.
    assert_eq!(
        arm_op("movs r0, #1, #30"),
        Op::Alu { op: Alu::Mov, s: true, rd: 0, rn: 0, src: Source::Imm { value: 4, carry: Some(false) } }
    );
    assert!(matches!(assemble(Cpu::ARM, "mov r0, #0x101", 0), Err(Error::Range(_))));
    // A stack's names for the four ways.
    assert_eq!(arm("ldmfd sp!, {r4, pc}", 0), arm("pop {r4, pc}", 0));
    assert_eq!(arm("stmfd sp!, {r4-r6, lr}", 0), arm("push {r4, r5, r6, lr}", 0));
    assert_eq!(arm("ldm r0, {r1}", 0), arm("ldmia r0, {r1}", 0));
    assert_eq!(arm("stmea r0, {r1}", 0), arm("stmia r0, {r1}", 0));
    assert_eq!(arm("ldmea r0, {r1}", 0), arm("ldmdb r0, {r1}", 0));
    // The loads and stores.
    let mem = |offset, index, wback| Op::Mem { load: true, bits: 32, signed: false, rt: 0, rn: 1, offset, index, wback };
    assert_eq!(arm_op("ldr r0, [r1]"), mem(Offset::Imm(0), true, false));
    assert_eq!(arm_op("ldr r0, [r1, #-0x10]!"), mem(Offset::Imm(-16), true, true));
    assert_eq!(arm_op("ldr r0, [r1], r2"), mem(Offset::Reg { rm: 2, shift: 0 }, false, true));
    assert_eq!(arm_op("ldr r0, [r1, r2, lsl #2]"), mem(Offset::Reg { rm: 2, shift: 2 }, true, false));
    assert_eq!(
        arm_op("ldr r0, [r1, -r2, asr #3]"),
        mem(Offset::Shifted { rm: 2, shift: Shift::Asr, amount: 3, subtract: true }, true, false)
    );
    assert_eq!(arm_op("ldr r0, [r1, r2, rrx]"), mem(Offset::Shifted { rm: 2, shift: Shift::Rrx, amount: 1, subtract: false }, true, false));
    assert_eq!(
        arm_op("strh r3, [r4], #-6"),
        Op::Mem { load: false, bits: 16, signed: false, rt: 3, rn: 4, offset: Offset::Imm(-6), index: false, wback: true }
    );
    assert_eq!(
        arm_op("ldrsb r3, [r4, r5]"),
        Op::Mem { load: true, bits: 8, signed: true, rt: 3, rn: 4, offset: Offset::Reg { rm: 5, shift: 0 }, index: true, wback: false }
    );
    let pair = Op::Dual { load: true, rt: 2, rt2: 3, rn: 4, offset: 8, index: true, wback: false };
    assert_eq!(arm_op("ldrd r2, r3, [r4, #8]"), pair);
    assert_eq!(arm_op("ldrd r2, [r4, #8]"), pair);
    assert!(assemble(Cpu::ARM, "ldrd r1, [r4]", 0).is_err());
    assert!(matches!(assemble(Cpu::ARM, "ldr r0, [r1, #4096]", 0), Err(Error::Range(_))));
    // A load by its address reads from the PC.
    assert_eq!(arm("ldr r0, 0x800c", 0x8000), 0xe59f_0004);
    assert_eq!(arm("ldr r0, 0x7ff8", 0x8000), 0xe51f_0010);
    // The rest of the machine.
    assert_eq!(arm_op("mlas r0, r1, r2, r3"), Op::Mul { s: true, rd: 0, rn: 1, rm: 2, acc: Some(3), subtract: false });
    assert_eq!(arm_op("smlal r0, r1, r2, r3"), Op::LongMul { signed: true, accumulate: true, lo: 0, hi: 1, rn: 2, rm: 3 });
    assert_eq!(arm_op("qdsub r0, r1, r2"), Op::SatArith { subtract: true, double: true, rd: 0, rm: 1, rn: 2 });
    assert_eq!(arm_op("uxtb r0, r1, ror #8"), Op::Extend { signed: false, bits: 8, rd: 0, rm: 1, rotate: 8 });
    assert_eq!(arm_op("ubfx r0, r1, #4, #8"), Op::Field { signed: false, rd: 0, rn: 1, lsb: 4, width: 8 });
    assert_eq!(arm_op("bfc r0, #4, #8"), Op::Insert { rd: 0, rn: None, lsb: 4, width: 8 });
    assert_eq!(arm_op("ssat r0, #16, r1, asr #4"), Op::Saturate { signed: true, rd: 0, rn: 1, bits: 16, shift: Shift::Asr, amount: 4 });
    assert_eq!(arm_op("movt r0, #0x1234"), Op::MovWide { rd: 0, imm: 0x1234, top: true });
    assert_eq!(arm_op("mrs r3, cpsr"), Op::Status { rd: 3 });
    assert_eq!(arm_op("strex r0, r1, [r2]"), Op::StoreExclusive { rd: 0, rt: 1, rn: 2, offset: 0 });
    assert_eq!(arm_op("blx 0x8012"), Op::Call { target: 0x8012, arm: true });
    assert_eq!(arm_op("swi #0x60000"), Op::Svc(6));
    assert_eq!(arm_op("bkpt #0xab"), Op::Trap);
    assert_eq!(arm_op("nop"), arm_op("mov r0, r0"));
    // The condition is the last of the mnemonic, and `bls` is no `bl`.
    assert_eq!(decode_arm(arm("addseq r0, r0, #1", 0), 0).cond, Some(0));
    assert_eq!(arm_op("bls 0x8000"), Op::Branch { cond: Some(9), target: 0x8000 });
    assert_eq!(arm_op("blls 0x8000"), Op::Call { target: 0x8000, arm: false });
    assert_eq!(arm("ldrhs r0, [r1]", 0), 0x2591_0000);
    assert_eq!(arm("ldrheq r0, [r1]", 0), 0x01d1_00b0);
    assert!(matches!(assemble(Cpu::ARM, "frobnicate r0", 0), Err(Error::Mnemonic(_))));
    assert!(matches!(assemble(Cpu::ARM, "add r0", 0), Err(Error::Operands(_))));
    assert!(matches!(assemble(Cpu::ARM, "bl elsewhere", 0), Err(Error::Symbol(_))));
}

#[test]
fn the_floating_point_unit_s_lines() {
    let fp = |text: &str| vfp::decode(arm(text, 0)).unwrap();
    assert_eq!(fp("vadd d0, d1, d2"), Fp::Arith { op: Arith::Add, double: true, d: 0, n: 1, m: 2 });
    assert_eq!(fp("vnmul.f32 s31, s30, s29"), Fp::Arith { op: Arith::Nmul, double: false, d: 31, n: 30, m: 29 });
    assert_eq!(fp("vnmls.f64 d3, d4, d5"), Fp::Accumulate { double: true, d: 3, n: 4, m: 5, negate_sum: true, negate_product: false });
    assert_eq!(fp("vabs.f32 s2, s3"), Fp::Unary { op: Unary::Abs, double: false, d: 2, m: 3 });
    assert_eq!(fp("vcvtr.u32.f32 s0, s1"), Fp::ToInt { double: false, signed: false, toward_zero: false, d: 0, m: 1 });
    assert_eq!(fp("vmov r2, r3, d17"), Fp::CorePair { to_core: true, d: 17, rt: 2, rt2: 3 });
    assert_eq!(fp("vmsr fpscr, r1"), Fp::Status { to_core: false, rt: 1 });
    assert_eq!(fp("vldr s5, [pc]"), Fp::Mem { load: true, double: false, d: 5, rn: 15, offset: 0 });
    assert_eq!(
        fp("vpush {s16, s17, s18}"),
        Fp::Multiple { load: false, double: false, d: 16, count: 3, rn: 13, wback: true, before: true }
    );
    assert_eq!(fp("vmov.f32 s1, #0.125"), Fp::Constant { double: false, d: 1, bits: u64::from(0.125f32.to_bits()) });
    assert_eq!(decode_arm(arm("vaddne.f32 s0, s1, s2", 0), 0).cond, Some(1));
    // The width the mnemonic says is the registers', and a constant is one the word can hold.
    assert!(assemble(Cpu::ARM, "vadd.f32 d0, d1, d2", 0).is_err());
    assert!(assemble(Cpu::ARM, "vadd.f64 d0, s1, d2", 0).is_err());
    assert!(matches!(assemble(Cpu::ARM, "vmov.f32 s0, #0.1", 0), Err(Error::Range(_))));
    assert!(assemble(Cpu::ARM, "vpush {d8, d10}", 0).is_err());
}

/// What no decoder here reads back: the words are the processors' manuals', from memory.
#[test]
fn the_unchecked_forms() {
    for (text, word) in [
        ("msr cpsr_c, r0", 0xe121_f000),
        ("msr cpsr_fc, r0", 0xe129_f000),
        ("msr cpsr, r0", 0xe129_f000),
        ("msr spsr_fsxc, lr", 0xe16f_f00e),
        ("msr cpsr_f, #0xf0000000", 0xe328_f20f),
        ("mrs r0, spsr", 0xe14f_0000),
        ("mrc p15, 0, r0, c1, c0, 0", 0xee11_0f10),
        ("mcr p15, 0, r0, c7, c10, 4", 0xee07_0f9a),
        ("swp r0, r1, [r2]", 0xe102_0091),
        ("swpb r3, r4, [r5]", 0xe145_3094),
        ("smulbb r0, r1, r2", 0xe160_0281),
        ("smultt r0, r1, r2", 0xe160_02e1),
        ("smlabb r0, r1, r2, r3", 0xe100_3281),
        ("smulwb r0, r1, r2", 0xe120_02a1),
        ("smlawb r0, r1, r2, r3", 0xe120_3281),
        ("smlalbb r0, r1, r2, r3", 0xe141_0382),
        ("umulls r0, r1, r2, r3", 0xe091_0392),
        ("smlals r4, r5, r6, r7", 0xe0f5_4796),
        ("ldmfd sp!, {r0, pc}^", 0xe8fd_8001),
        ("stmdb sp, {r0-lr}^", 0xe94d_7fff),
        ("ldrd r0, r1, [r2, r3]", 0xe182_00d3),
        ("ldrt r0, [r1], #4", 0xe4b1_0004),
        ("strbt r0, [r1], -r2", 0xe661_0002),
        ("pld [r1]", 0xf5d1_f000),
        ("pld [r1, #-4]", 0xf551_f004),
        ("bkpt #0xab", 0xe120_0a7b),
        ("udf #0", 0xe7f0_00f0),
        ("nop", 0xe1a0_0000),
    ] {
        assert_eq!(arm(text, 0), word, "{text}");
    }
}

/// A run of words that do not repeat.
fn words(count: usize) -> impl Iterator<Item = u32> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    (0..count).map(move |_| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) as u32
    })
}

/// The word's line assembles to a word the decoder reads as the same operation under the same
/// condition. Whether it did: a word with no line is not counted.
fn arm_round_trip(word: u32, address: u64) -> bool {
    let Some(text) = arm_text(word, address) else { return false };
    let back = assemble(Cpu::ARM, &text, address).unwrap_or_else(|error| panic!("{word:08x} `{text}`: {error}"));
    let (first, second) = (decode_arm(word, address), decode_arm(back, address));
    assert_eq!((second.op, second.cond), (first.op, first.cond), "{word:08x} `{text}` came back as {back:08x}");
    true
}

#[test]
fn every_arm_word_the_decoder_reads_comes_back() {
    let address = 0x0200_0000;
    let mut read = 0;
    let mut kinds = std::collections::BTreeSet::new();
    for word in words(15_000) {
        for &(clear, set) in ARM_CORNERS {
            for word in [word & !clear | set, word & !clear | set | 0xe000_0000] {
                if arm_round_trip(word, address) {
                    read += 1;
                    // The operation's name, and for the floating-point unit the instruction's.
                    let name = match decode_arm(word, address).op {
                        Op::Fp(fp) => format!("{fp:?}"),
                        op => format!("{op:?}"),
                    };
                    kinds.insert(name.split([' ', '(', '{']).next().unwrap_or_default().to_owned());
                }
            }
        }
    }
    assert!(read > 200_000, "only {read} words were read");
    // Every operation the decoder has for ARM code was among them.
    let all = "Accumulate Adr Alu Arith Bits Branch BranchReg Call Compare Constant Core CorePair Div Dual Extend Field FromInt HighMul \
               Insert LongMul Mem MovWide Mul Multiple SatArith Saturate Status StoreExclusive Svc ToInt Trap Unary Width";
    assert_eq!(kinds.iter().map(String::as_str).collect::<Vec<_>>().join(" "), all);
}

/// Any word, then the corners a word at random seldom falls in, each as the bits to clear and
/// the bits to set: the multiplies and the instructions beside them, the later ones in the space
/// of a register offset, the floating-point unit's, and the instructions of one fixed pattern.
const ARM_CORNERS: &[(u32, u32)] = &[
    (0, 0),
    (0x0e00_0090, 0x90),
    (0x0f10_0000, 0x0100_0000),
    (0x0e00_0010, 0x0600_0010),
    (0x0c00_0e00, 0x0c00_0a00),
    (0x0fb0_0e50, 0x0eb0_0a40),
    (0x0f00_0e10, 0x0e00_0a10),
    (0x0fff_ffd0, 0x012f_ff10),
    (0x0fff_0ff0, 0x016f_0f10),
    (0x0fff_0fff, 0x010f_0000),
    (0x0faf_03f0, 0x06af_0070),
    (0x0fbf_0f70, 0x06bf_0f30),
    (0x0ff0_0fff, 0x0190_0f9f),
    (0x0ff0_0ff0, 0x0180_0f90),
    (0x0ff0_f0d0, 0x0750_f010),
    (0x0f90_0ff0, 0x0100_0050),
    (0x0ff0_00f0, 0x0120_0070),
    (0x0ff0_00f0, 0x07f0_00f0),
];

/// The same for Thumb: the encoding's line assembles to one the decoder reads as the same.
fn thumb_round_trip(raw: u32, address: u64) -> bool {
    let Some(text) = thumb_text(raw, address) else { return false };
    let back = assemble(Cpu::THUMB, &text, address).unwrap_or_else(|error| panic!("{raw:04x} `{text}`: {error}"));
    let op = |raw: u32| decode_raw(raw, address, None).map(|Decoded { op, len, .. }| (op, len));
    assert_eq!(op(back), op(raw), "{raw:04x} `{text}` came back as {back:04x}");
    true
}

#[test]
fn every_thumb_halfword_comes_back() {
    let address = 0x0800_0400;
    let read = (0..0xe800).filter(|&half| thumb_round_trip(half, address)).count();
    assert!(read > 55_000, "only {read} halfwords were read");
    // The pairs of halves: `bl`, and `blx` to a word's boundary.
    let mut pairs = 0;
    for word in words(20_000) {
        let pair = word & 0x07ff_17ff | 0xf000_e800;
        let known = thumb_round_trip(pair, address);
        assert_eq!(known, pair & 0x1000 != 0 || pair & 1 == 0, "{pair:08x}");
        if known {
            assert_eq!(assemble(Cpu::THUMB, &thumb_text(pair, address).unwrap(), address), Ok(pair));
            pairs += 1;
        }
    }
    assert!(pairs > 10_000);
}

#[test]
fn thumb_lines_are_the_halfwords_they_say() {
    // The halfwords the decoder's own tests read.
    for (raw, text, address) in [
        (0x4340, "muls r0, r0, r0", 0),
        (0x4770, "bx lr", 0),
        (0xbc02, "pop {r1}", 0),
        (0x4708, "bx r1", 0),
        (0x4487, "add pc, pc, r0", 0),
        (0x469f, "mov pc, r3", 0),
        (0x46f7, "mov pc, lr", 0),
        (0x4478, "add r0, r0, pc", 0),
        (0x2001, "movs r0, #0x1", 0),
        (0x4e0f, "ldr r6, [pc, #60]", 0x20140),
        (0xd8ef, "bhi 0x20148", 0x20166),
        (0xbd70, "pop {r4, r5, r6, pc}", 0),
        (0xf7ff_ffc6, "bl 0x20118", 0x20188),
    ] {
        assert_eq!(thumb(text, address), raw, "{text}");
        assert_eq!(thumb_text(raw, address).as_deref(), Some(text), "{raw:04x}");
    }
    let imm = |value| Source::Imm { value, carry: None };
    let reg = |rm| Source::Reg { rm, shift: Shift::Lsl, amount: 0 };
    assert_eq!(thumb_op("adds r0, #200"), Op::Alu { op: Alu::Add, s: true, rd: 0, rn: 0, src: imm(200) });
    assert_eq!(thumb_op("subs r1, r2, #7"), Op::Alu { op: Alu::Sub, s: true, rd: 1, rn: 2, src: imm(7) });
    assert_eq!(thumb_op("adds r1, r2, r3"), Op::Alu { op: Alu::Add, s: true, rd: 1, rn: 2, src: reg(3) });
    assert_eq!(thumb_op("add r0, r8"), Op::Alu { op: Alu::Add, s: false, rd: 0, rn: 0, src: reg(8) });
    assert_eq!(thumb_op("add sp, #16"), Op::Alu { op: Alu::Add, s: false, rd: 13, rn: 13, src: imm(16) });
    assert_eq!(thumb_op("sub sp, sp, #16"), Op::Alu { op: Alu::Sub, s: false, rd: 13, rn: 13, src: imm(16) });
    assert_eq!(thumb_op("add r1, sp, #8"), Op::Alu { op: Alu::Add, s: false, rd: 1, rn: 13, src: imm(8) });
    assert_eq!(thumb_op("movs r0, r1"), Op::Alu { op: Alu::Mov, s: true, rd: 0, rn: 0, src: reg(1) });
    assert_eq!(thumb_op("mov r0, r1"), Op::Alu { op: Alu::Mov, s: false, rd: 0, rn: 0, src: reg(1) });
    assert_eq!(
        thumb_op("asrs r0, r1, #32"),
        Op::Alu { op: Alu::Mov, s: true, rd: 0, rn: 0, src: Source::Reg { rm: 1, shift: Shift::Asr, amount: 32 } }
    );
    assert_eq!(
        thumb_op("rors r0, r1"),
        Op::Alu { op: Alu::Mov, s: true, rd: 0, rn: 0, src: Source::RegReg { rm: 0, shift: Shift::Ror, rs: 1 } }
    );
    assert_eq!(thumb_op("negs r0, r1"), thumb_op("rsbs r0, r1, #0"));
    assert_eq!(thumb_op("orrs r0, r1, r0"), thumb_op("orrs r0, r1"));
    assert_eq!(thumb_op("cmp r0, r9"), Op::Alu { op: Alu::Cmp, s: true, rd: 0, rn: 0, src: reg(9) });
    let mem = |bits, signed, rn, offset| Op::Mem { load: true, bits, signed, rt: 0, rn, offset, index: true, wback: false };
    assert_eq!(thumb_op("ldr r0, [sp, #8]"), mem(32, false, 13, Offset::Imm(8)));
    assert_eq!(thumb_op("ldrh r0, [r1, #62]"), mem(16, false, 1, Offset::Imm(62)));
    assert_eq!(thumb_op("ldrsh r0, [r1, r2]"), mem(16, true, 1, Offset::Reg { rm: 2, shift: 0 }));
    assert_eq!(thumb_op("ldrb r0, [r1]"), mem(8, false, 1, Offset::Imm(0)));
    assert_eq!(thumb_op("stmia r0!, {r1, r2}"), Op::Multiple { load: false, rn: 0, list: 6, wback: true, before: false, swapped: false });
    assert_eq!(thumb_op("ldmia r0, {r0, r1}"), Op::Multiple { load: true, rn: 0, list: 3, wback: false, before: false, swapped: false });
    assert_eq!(thumb_op("push {r4-r7, lr}"), Op::Multiple { load: false, rn: 13, list: 0x40f0, wback: true, before: true, swapped: false });
    assert_eq!(thumb_op("blx 0x8010"), Op::Call { target: 0x8010, arm: true });
    assert_eq!(thumb_op("adr r1, 0x8010"), Op::Adr { rd: 1, target: 0x8010 });
    assert_eq!(thumb_op("swi #6"), Op::Svc(6));
    assert_eq!(thumb_op("bkpt #0xab"), Op::Bkpt(0xab));
    assert_eq!(thumb("nop", 0), 0x46c0);
    // Thumb has each operation in one form: the other is refused, and says so.
    for wrong in ["mov r0, #1", "add r0, r1, r2", "ands r0, r1, r2", "and r0, r1", "ldmia r0!, {r0, r1}", "adds r0, r8, r1", "bleq 0x8000"]
    {
        assert!(assemble(Cpu::THUMB, wrong, 0x8000).is_err(), "{wrong}");
    }
    assert!(matches!(assemble(Cpu::THUMB, "ldr r0, [r1, #2]", 0), Err(Error::Range(_))));
    assert!(matches!(assemble(Cpu::THUMB, "beq 0x8200", 0x8000), Err(Error::Range(_))));
    assert!(matches!(assemble(Cpu::THUMB, "bl 0x800000", 0), Err(Error::Range(_))));
}

#[test]
fn the_places_hold_their_distances() {
    assert_eq!(RelocKind::ArmBranch24.apply(0xea00_0000, 0x8000, 0x8010), Ok(0xea00_0002));
    assert_eq!(RelocKind::ArmBranch24.apply(0x1a00_0000, 0x8000, 0x7ff8), Ok(0x1aff_fffc));
    assert_eq!(RelocKind::ArmBlx24.apply(0xfa00_0000, 0x8000, 0x8012), Ok(0xfb00_0002));
    assert_eq!(RelocKind::ArmLiteral12.apply(0xe59f_0000, 0x8000, 0x800c), Ok(0xe59f_0004));
    assert_eq!(RelocKind::ArmLiteral12.apply(0xe59f_0000, 0x8000, 0x8000), Ok(0xe51f_0008));
    assert_eq!(RelocKind::ArmAdr.apply(0xe28f_0000, 0x8000, 0x8018), Ok(0xe28f_0010));
    assert_eq!(RelocKind::ArmAdr.apply(0xe28f_0000, 0x8000, 0x7008), Ok(0xe24f_0a01));
    assert_eq!(RelocKind::ThumbBranch8.apply(0xd800, 0x20166, 0x20148), Ok(0xd8ef));
    assert_eq!(RelocKind::ThumbBranch11.apply(0xe000, 0x100, 0x100), Ok(0xe7fe));
    // The pair as its bytes lie: the first halfword is the low one.
    assert_eq!(RelocKind::ThumbCall22.apply(0xf800_f000, 0x20188, 0x20118), Ok(0xffc6_f7ff));
    assert_eq!(RelocKind::ThumbBlx22.apply(0xe800_f000, 0x8002, 0x8010), Ok(0xe806_f000));
    assert_eq!(RelocKind::ThumbPc8.apply(0x4e00, 0x20140, 0x20180), Ok(0x4e0f));
    assert_eq!(RelocKind::ThumbPc8.apply(0x4e00, 0x20142, 0x20180), Ok(0x4e0f));
    for (kind, place, value) in [
        (RelocKind::ArmBranch24, 0, 0x0200_0008),
        (RelocKind::ArmBranch24, 0, 0x102),
        (RelocKind::ArmBlx24, 0, 0x101),
        (RelocKind::ArmLiteral12, 0, 0x1008),
        (RelocKind::ArmAdr, 0, 0x109),
        (RelocKind::ThumbBranch8, 0, 0x104),
        (RelocKind::ThumbBranch11, 0, 0x804),
        (RelocKind::ThumbCall22, 0, 0x40_0004),
        (RelocKind::ThumbBlx22, 0, 0x102),
        (RelocKind::ThumbPc8, 0x10, 0x8),
        (RelocKind::ThumbPc8, 0, 0x402),
    ] {
        assert!(kind.apply(0, place, value).is_err(), "{kind:?} from {place:#x} to {value:#x}");
    }
    for kind in [RelocKind::ArmBranch24, RelocKind::ArmAdr, RelocKind::ThumbCall22, RelocKind::ThumbPc8] {
        assert!(kind.relative());
    }
    assert_eq!((RelocKind::ArmAdr.size(), RelocKind::ThumbCall22.size(), RelocKind::ThumbBranch8.size()), (4, 4, 2));
}

fn source(cpu: Cpu, text: &str) -> Object {
    assemble_source(cpu, text).unwrap_or_else(|error| panic!("{error}"))
}

fn arm_words(bytes: &[u8]) -> Vec<u32> {
    bytes.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word)).collect()
}

#[test]
fn an_arm_source_with_its_literal_pool() {
    let object = source(
        Cpu::ARM,
        "       .text
                .global start
        start:  ldr   r0, =0x12345678     @ a word of the pool
                ldr   r1, =table          @ another, which the linker fills in
                ldr   r2, =0xff           @ a mov holds this one
                ldr   r3, =0xffffff00     ; and a mvn this
        loop:   subs  r2, r2, #1
                bne   loop
                adr   r4, table
                bl    elsewhere           // not of this text
                bx    lr
                .pool
        table:  .word 1, 2",
    );
    assert_eq!(object.cpu, Cpu::ARM);
    let text = &object.sections[0];
    assert_eq!(
        arm_words(&text.bytes),
        [
            0xe59f_001c,
            0xe59f_101c,
            0xe3a0_20ff,
            0xe3e0_30ff,
            0xe252_2001,
            0x1aff_fffd,
            0xe28f_400c,
            0xeb00_0000,
            0xe12f_ff1e,
            0x1234_5678,
            0,
            1,
            2
        ]
    );
    // The decoder reads the loads as of the pool's two words, and the branch as to the label.
    let op = |at: usize| decode_arm(arm_words(&text.bytes)[at / 4], at as u64).op;
    assert_eq!(arm_text(arm_words(&text.bytes)[0], 0).as_deref(), Some("ldr r0, [pc, #28]"));
    assert_eq!(op(0x14), Op::Branch { cond: Some(1), target: 0x10 });
    assert_eq!(op(0x18), Op::Adr { rd: 4, target: 0x2c });
    assert_eq!(
        text.relocs,
        [
            Reloc { offset: 0x1c, kind: RelocKind::ArmBranch24, symbol: "elsewhere".to_owned(), addend: 0 },
            Reloc { offset: 0x28, kind: RelocKind::Abs32, symbol: "table".to_owned(), addend: 0 },
        ]
    );
    let symbols: Vec<(&str, u64, bool)> =
        object.symbols.iter().map(|symbol| (symbol.name.as_str(), symbol.offset, symbol.global)).collect();
    assert_eq!(symbols, [("start", 0, true), ("loop", 0x10, false), ("table", 0x2c, false)]);
    assert_eq!(object.undefined(), ["elsewhere"]);
    assert_eq!(object.image(0x0200_0000), Err(Error::Symbol("elsewhere".to_owned())));

    // A pool nothing writes goes to the end of its section, one word for the same constant twice,
    // and a program of one file has its addresses filled in.
    let object = source(
        Cpu::ARM,
        "       ldr r0, =0x12345678
                ldr r1, =0x12345678
                ldr r2, =here+4
                .data
                .word 7
                .text
        here:   bl  here",
    );
    let image = object.image(0x0200_0000).unwrap();
    assert_eq!(arm_words(&image), [0xe59f_0008, 0xe59f_1004, 0xe59f_2004, 0xebff_fffe, 0x1234_5678, 0x0200_0010, 7]);
    assert_eq!(object.sections[0].relocs.len(), 1);
}

#[test]
fn a_source_of_both_states() {
    let object = source(
        Cpu::ARM,
        "       .arm
        entry:  adr   r0, thumb_code+1    @ the address with the bit that says Thumb
                bx    r0
                .thumb
        thumb_code:
                push  {r4, lr}
                ldr   r4, =0xdeadbeef
                movs  r0, #0
        again:  adds  r0, #1
                cmp   r0, #10
                blt   again
                bl    helper
                pop   {r4, pc}
                .pool
        helper: bx    lr
                .byte 1
                .arm
        back:   mov   pc, lr",
    );
    let text = &object.sections[0];
    assert_eq!(text.relocs, []);
    let halves: Vec<u16> = text.bytes[8..0x22].as_chunks::<2>().0.iter().map(|half| u16::from_le_bytes(*half)).collect();
    assert_eq!(arm_words(&text.bytes[..8]), [0xe28f_0001, 0xe12f_ff10]);
    assert_eq!(halves, [0xb510, 0x4c04, 0x2000, 0x3001, 0x280a, 0xdbfc, 0xf000, 0xf804, 0xbd10, 0, 0xbeef, 0xdead, 0x4770]);
    assert_eq!(text.bytes[0x22..], [1, 0, 0x0e, 0xf0, 0xa0, 0xe1]);
    // The decoder reads the Thumb code as what the source says.
    let op = |at: usize| {
        let raw = u32::from(halves[(at - 8) / 2]);
        let raw = if raw >> 11 >= 0x1d { raw << 16 | u32::from(halves[(at - 8) / 2 + 1]) } else { raw };
        decode_raw(raw, at as u64, None).unwrap().op
    };
    assert_eq!(
        op(0x0a),
        Op::Mem { load: true, bits: 32, signed: false, rt: 4, rn: 15, offset: Offset::Imm(16), index: true, wback: false }
    );
    assert_eq!(op(0x12), Op::Branch { cond: Some(11), target: 0x0e });
    assert_eq!(op(0x14), Op::Call { target: 0x20, arm: false });
    let symbols: Vec<(&str, u64)> = object.symbols.iter().map(|symbol| (symbol.name.as_str(), symbol.offset)).collect();
    assert_eq!(symbols, [("entry", 0), ("thumb_code", 8), ("again", 0x0e), ("helper", 0x20), ("back", 0x24)]);

    // A text that starts in Thumb state, and a call the linker is left with.
    let object = source(Cpu::THUMB, "bl far\n.code 32\nbl far\nblx near\n.code 16\nnear: bx lr");
    assert_eq!(object.sections[0].bytes, [0x00, 0xf0, 0x00, 0xf8, 0x00, 0x00, 0x00, 0xeb, 0xff, 0xff, 0xff, 0xfa, 0x70, 0x47]);
    assert_eq!(
        object.sections[0].relocs,
        [
            Reloc { offset: 0, kind: RelocKind::ThumbCall22, symbol: "far".to_owned(), addend: 0 },
            Reloc { offset: 4, kind: RelocKind::ArmBranch24, symbol: "far".to_owned(), addend: 0 },
        ]
    );
}

#[test]
fn a_source_s_errors_name_their_lines() {
    let line = |cpu, text: &str| {
        let error = assemble_source(cpu, text).unwrap_err();
        (error.line, error.error)
    };
    assert!(matches!(line(Cpu::ARM, "nop\nfrob r0"), (2, Error::Mnemonic(_))));
    // The lines after a pool are still the source's.
    assert!(matches!(line(Cpu::ARM, "ldr r0, =0x11111111\n.pool\n.bogus 1"), (3, Error::Directive(_))));
    assert!(matches!(line(Cpu::ARM, "nop\nldr r0, =0x11111111\n.space 5000\n.pool"), (2, Error::Range(_))));
    assert!(matches!(line(Cpu::THUMB, "nop\nbeq far\n.space 600\nfar: nop"), (2, Error::Range(_))));
    assert!(matches!(line(Cpu::ARM, ".syntax divided"), (1, Error::Directive(_))));
    assert!(matches!(line(Cpu::ARM, ".byte 1\nb there\nthere:"), (2, Error::Range(_))));
    assert!(matches!(line(Cpu::THUMB, "movs r0, #1\nmov r0, #1"), (2, Error::Operands(_))));
    assert!(matches!(line(Cpu::ARM, "x: nop\nx: nop"), (2, Error::Duplicate(_))));
    // A number is an offset in the section.
    let object = source(Cpu::ARM, "nop\nb 0\nbl 0x10");
    assert_eq!(arm_words(&object.sections[0].bytes), [0xe1a0_0000, 0xeaff_fffd, 0xeb00_0000]);
}
