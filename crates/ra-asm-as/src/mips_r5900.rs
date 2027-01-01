//! The R5900 of the `PlayStation` 2: the forms its decoder's rows do not spell out.
//!
//! - The multimedia instructions the decoder has no row for (`plzcw`, `pmfhl.lw` and its four
//!   other formats, `pmthl.lw`, `pext5`, `ppac5`, `padsbh`, and the multiplies and divides
//!   `pmaddw`, `pmsubw`, `pmultw`, `pdivw`, `pmaddh`, `phmadh`, `pmsubh`, `phmsbh`, `pmulth`,
//!   `pdivbw`, `pmadduw`, `pmultuw`, `pdivuw`), and the ones it prints with three registers that
//!   take fewer (`pabsw $2, $3`, `pmfhi $2`, `pmthi $2`, `pexeh $2, $3`).
//! - Coprocessor 2, the first vector unit in macro mode, which the decoder prints as `cop2`: each
//!   instruction is the micro mode's with `v` before its name, so `vadd.xyz $vf1, $vf2, $vf3`,
//!   `vmulax.xyzw $ACC, $vf2, $vf3x`, `vdiv $Q, $vf1x, $vf2y`, `vlqi.xyzw $vf1, ($vi2++)`,
//!   `viaddi $vi1, $vi2, -3`; `vcallms` with the address in the micro memory it calls, in bytes,
//!   and `vcallmsr $vi27`; the moves with the vector unit's names (`qmfc2 $2, $vf3`,
//!   `cfc2 $2, $vi16`, and `qmfc2.i`, `qmtc2.i`, `cfc2.i`, `ctc2.i`, which wait for the micro
//!   program); `lqc2 $vf1, 0x10($4)` and `sqc2`; and the branches `bc2f`, `bc2t`, `bc2fl`, `bc2tl`.
//!   A register is `$vf12` or `vf12`, `$vi3` or `vi03`, and `$ACC`, `$Q`, `$I`, `$R` in either case.
//! - The bits the decoder's text leaves out: the code of `syscall`, `break` and the conditional
//!   traps, the operation of `cache`, `sync.l` and `sync.p`, and `pref`.

use std::sync::LazyLock;

use crate::mips_ext::{Arg, Spec, Step};

const RS: Arg = Arg::Gpr(21);
const RT: Arg = Arg::Gpr(16);
const RD: Arg = Arg::Gpr(11);

/// The opcode of the multimedia instructions.
const MMI: u32 = 0x1c << 26;
/// Coprocessor 2 with the bit that makes the word an operation of the vector unit.
const COP2: u32 = (0x12 << 26) | (1 << 25);

const FD: Arg = Arg::Vf(6);
const FS: Arg = Arg::Vf(11);
const FT: Arg = Arg::Vf(16);
const ID: Arg = Arg::Vi(6);
const IS: Arg = Arg::Vi(11);
const IT: Arg = Arg::Vi(16);
const ACC: Arg = Arg::Lit("$ACC");
const Q: Arg = Arg::Lit("$Q");
const I: Arg = Arg::Lit("$I");
const R: Arg = Arg::Lit("$R");
/// `fs` and `ft` with the lane the `fsf` and `ftf` fields select.
const FSF: Arg = Arg::VfLane { lo: 11, lane: 21 };
const FTF: Arg = Arg::VfLane { lo: 16, lane: 23 };

/// A multimedia instruction of a group: the group's function and the operation's number in the
/// shift-amount field.
fn mmi(table: &mut Vec<Spec>, name: &str, funct: u32, sa: u32, args: &[Arg]) {
    table.push(Spec::new(name, MMI | (sa << 6) | funct, args));
}

fn multimedia(table: &mut Vec<Spec>) {
    const MMI0: u32 = 0x08;
    const MMI1: u32 = 0x28;
    const MMI2: u32 = 0x09;
    const MMI3: u32 = 0x29;
    mmi(table, "plzcw", 0x04, 0, &[RD, RS]);
    for (sa, format) in (0..).zip(["lw", "uw", "slw", "lh", "sh"]) {
        mmi(table, &format!("pmfhl.{format}"), 0x30, sa, &[RD]);
    }
    mmi(table, "pmthl.lw", 0x31, 0, &[RS]);
    mmi(table, "pext5", MMI0, 30, &[RD, RT]);
    mmi(table, "ppac5", MMI0, 31, &[RD, RT]);
    mmi(table, "padsbh", MMI1, 4, &[RD, RS, RT]);
    mmi(table, "pmaddw", MMI2, 0, &[RD, RS, RT]);
    mmi(table, "pmsubw", MMI2, 4, &[RD, RS, RT]);
    mmi(table, "pmultw", MMI2, 12, &[RD, RS, RT]);
    mmi(table, "pdivw", MMI2, 13, &[RS, RT]);
    mmi(table, "pmaddh", MMI2, 16, &[RD, RS, RT]);
    mmi(table, "phmadh", MMI2, 17, &[RD, RS, RT]);
    mmi(table, "pmsubh", MMI2, 20, &[RD, RS, RT]);
    mmi(table, "phmsbh", MMI2, 21, &[RD, RS, RT]);
    mmi(table, "pmulth", MMI2, 28, &[RD, RS, RT]);
    mmi(table, "pdivbw", MMI2, 29, &[RS, RT]);
    mmi(table, "pmadduw", MMI3, 0, &[RD, RS, RT]);
    mmi(table, "pmultuw", MMI3, 12, &[RD, RS, RT]);
    mmi(table, "pdivuw", MMI3, 13, &[RS, RT]);
    // The forms the decoder prints with three registers that read fewer.
    mmi(table, "pabsw", MMI1, 1, &[RD, RT]);
    mmi(table, "pabsh", MMI1, 5, &[RD, RT]);
    mmi(table, "pmfhi", MMI2, 8, &[RD]);
    mmi(table, "pmflo", MMI2, 9, &[RD]);
    mmi(table, "pexeh", MMI2, 26, &[RD, RT]);
    mmi(table, "prevh", MMI2, 27, &[RD, RT]);
    mmi(table, "pexew", MMI2, 30, &[RD, RT]);
    mmi(table, "prot3w", MMI2, 31, &[RD, RT]);
    mmi(table, "pmthi", MMI3, 8, &[RS]);
    mmi(table, "pmtlo", MMI3, 9, &[RS]);
    mmi(table, "pexch", MMI3, 26, &[RD, RT]);
    mmi(table, "pcpyh", MMI3, 27, &[RD, RT]);
    mmi(table, "pexcw", MMI3, 30, &[RD, RT]);
}

/// The bits the decoder's text has no place for.
fn system(table: &mut Vec<Spec>) {
    let code = Arg::Imm { lo: 6, width: 20, signed: false };
    let trap_code = Arg::Imm { lo: 6, width: 10, signed: false };
    table.push(Spec::new("syscall", 0x0c, &[code]));
    table.push(Spec::new("break", 0x0d, &[code]));
    for (name, funct) in [("tge", 0x30), ("tgeu", 0x31), ("tlt", 0x32), ("tltu", 0x33), ("teq", 0x34), ("tne", 0x36)] {
        table.push(Spec::new(name, funct, &[RS, RT, trap_code]));
    }
    table.push(Spec::new("sync.l", 0x0f, &[]));
    table.push(Spec::new("sync.p", 0x0f | (0x10 << 6), &[]));
    let hint = Arg::Imm { lo: 16, width: 5, signed: false };
    table.push(Spec::new("cache", 0x2f << 26, &[hint, Arg::Mem { low: 0 }]));
    table.push(Spec::new("pref", 0x33 << 26, &[hint, Arg::Mem { low: 0 }]));
}

/// A word of coprocessor 2 that is none of the vector unit's operations.
fn moves(table: &mut Vec<Spec>) {
    let cop2 = 0x12 << 26;
    for (rs, name, register) in [(1, "qmfc2", Arg::Vf(11)), (2, "cfc2", Arg::Vc(11)), (5, "qmtc2", Arg::Vf(11)), (6, "ctc2", Arg::Vc(11))] {
        table.push(Spec::new(name, cop2 | (rs << 21), &[RT, register]));
        table.push(Spec::new(format!("{name}.i"), cop2 | (rs << 21) | 1, &[RT, register]));
    }
    for (rt, name) in (0..).zip(["bc2f", "bc2t", "bc2fl", "bc2tl"]) {
        table.push(Spec::new(name, cop2 | (8 << 21) | (rt << 16), &[Arg::Target]));
    }
    table.push(Spec::new("lqc2", 0x36 << 26, &[FT, Arg::Mem { low: 0 }]));
    table.push(Spec::new("sqc2", 0x3e << 26, &[FT, Arg::Mem { low: 0 }]));
}

/// The 11-bit opcode of the operation numbered `at` among those whose opcode goes on into the
/// `fd` field: its low two bits stay where they are and the rest go above the four bits set.
fn extended(at: u32) -> u32 {
    COP2 | ((at >> 2) << 6) | 0x3c | (at & 3)
}

/// The vector unit's operations in macro mode.
fn vector_unit(table: &mut Vec<Spec>) {
    const LANES: [&str; 4] = ["x", "y", "z", "w"];
    let broadcast = |at: usize| Arg::VfLanes { lo: 16, lanes: LANES[at] };
    // The arithmetic whose third operand is one lane of `ft`: into `fd`, then into the accumulator.
    for (group, name) in (0..).zip(["vadd", "vsub", "vmadd", "vmsub", "vmax", "vmini", "vmul"]) {
        for (at, lane) in (0..).zip(LANES) {
            table.push(Spec::dest(format!("{name}{lane}"), COP2 | (group << 2) | at, &[FD, FS, broadcast(at as usize)]));
        }
    }
    for (group, name) in [(0, "vadda"), (1, "vsuba"), (2, "vmadda"), (3, "vmsuba"), (6, "vmula")] {
        for (at, lane) in (0..).zip(LANES) {
            table.push(Spec::dest(format!("{name}{lane}"), extended((group << 2) | at), &[ACC, FS, broadcast(at as usize)]));
        }
    }
    // With `Q`, with `I`, and lane by lane with `ft`.
    for (funct, name, last) in [
        (0x1c, "vmulq", Q),
        (0x1d, "vmaxi", I),
        (0x1e, "vmuli", I),
        (0x1f, "vminii", I),
        (0x20, "vaddq", Q),
        (0x21, "vmaddq", Q),
        (0x22, "vaddi", I),
        (0x23, "vmaddi", I),
        (0x24, "vsubq", Q),
        (0x25, "vmsubq", Q),
        (0x26, "vsubi", I),
        (0x27, "vmsubi", I),
        (0x28, "vadd", FT),
        (0x29, "vmadd", FT),
        (0x2a, "vmul", FT),
        (0x2b, "vmax", FT),
        (0x2c, "vsub", FT),
        (0x2d, "vmsub", FT),
        (0x2e, "vopmsub", FT),
        (0x2f, "vmini", FT),
    ] {
        table.push(Spec::dest(name, COP2 | funct, &[FD, FS, last]));
    }
    for (at, name, last) in [
        (0x1c, "vmulaq", Q),
        (0x1e, "vmulai", I),
        (0x20, "vaddaq", Q),
        (0x21, "vmaddaq", Q),
        (0x22, "vaddai", I),
        (0x23, "vmaddai", I),
        (0x24, "vsubaq", Q),
        (0x25, "vmsubaq", Q),
        (0x26, "vsubai", I),
        (0x27, "vmsubai", I),
        (0x28, "vadda", FT),
        (0x29, "vmadda", FT),
        (0x2a, "vmula", FT),
        (0x2c, "vsuba", FT),
        (0x2d, "vmsuba", FT),
        (0x2e, "vopmula", FT),
    ] {
        table.push(Spec::dest(name, extended(at), &[ACC, FS, last]));
    }
    // `ft` from `fs`: the conversions, `vabs` and the moves.
    for (at, name) in (0x10..).zip(["vitof0", "vitof4", "vitof12", "vitof15", "vftoi0", "vftoi4", "vftoi12", "vftoi15"]) {
        table.push(Spec::dest(name, extended(at), &[FT, FS]));
    }
    for (at, name) in [(0x1d, "vabs"), (0x30, "vmove"), (0x31, "vmr32")] {
        table.push(Spec::dest(name, extended(at), &[FT, FS]));
    }
    table.push(Spec::dest("vclipw", extended(0x1f), &[Arg::VfLanes { lo: 11, lanes: "xyz" }, Arg::VfLanes { lo: 16, lanes: "w" }]));
    table.push(Spec::new("vnop", extended(0x2f), &[]));
    // The loads and stores of a vector through an integer register that steps.
    let through = |lo: u8, step: Step| Arg::ViAt { lo, step };
    table.push(Spec::dest("vlqi", extended(0x34), &[FT, through(11, Step::Increment)]));
    table.push(Spec::dest("vsqi", extended(0x35), &[FS, through(16, Step::Increment)]));
    table.push(Spec::dest("vlqd", extended(0x36), &[FT, through(11, Step::Decrement)]));
    table.push(Spec::dest("vsqd", extended(0x37), &[FS, through(16, Step::Decrement)]));
    // The divider.
    table.push(Spec::new("vdiv", extended(0x38), &[Q, FSF, FTF]));
    table.push(Spec::new("vsqrt", extended(0x39), &[Q, FTF]));
    table.push(Spec::new("vrsqrt", extended(0x3a), &[Q, FSF, FTF]));
    table.push(Spec::new("vwaitq", extended(0x3b), &[]));
    // Between the integer registers, the vectors and memory.
    table.push(Spec::new("vmtir", extended(0x3c), &[IT, FSF]));
    table.push(Spec::dest("vmfir", extended(0x3d), &[FT, IS]));
    table.push(Spec::dest("vilwr", extended(0x3e), &[IT, through(11, Step::Plain)]));
    table.push(Spec::dest("viswr", extended(0x3f), &[IT, through(11, Step::Plain)]));
    // The random number register.
    table.push(Spec::dest("vrnext", extended(0x40), &[FT, R]));
    table.push(Spec::dest("vrget", extended(0x41), &[FT, R]));
    table.push(Spec::new("vrinit", extended(0x42), &[R, FSF]));
    table.push(Spec::new("vrxor", extended(0x43), &[R, FSF]));
    // The integer arithmetic.
    for (funct, name) in [(0x30, "viadd"), (0x31, "visub"), (0x34, "viand"), (0x35, "vior")] {
        table.push(Spec::new(name, COP2 | funct, &[ID, IS, IT]));
    }
    table.push(Spec::new("viaddi", COP2 | 0x32, &[IT, IS, Arg::Imm { lo: 6, width: 5, signed: true }]));
    // The calls of a micro program: at an address, or at the one a control register holds.
    table.push(Spec::new("vcallms", COP2 | 0x38, &[Arg::Scaled { lo: 6, width: 15, shift: 3 }]));
    table.push(Spec::new("vcallmsr", COP2 | 0x39, &[Arg::Vc(11)]));
}

static SPECS: LazyLock<Vec<Spec>> = LazyLock::new(|| {
    let mut table = Vec::new();
    multimedia(&mut table);
    system(&mut table);
    moves(&mut table);
    vector_unit(&mut table);
    table
});

/// The forms of the R5900 beside its decoder's rows.
pub(crate) fn specs() -> &'static [Spec] {
    &SPECS
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ra_asm_arch::Arch;
    use ra_asm_mips::Mips;
    use ra_asm_vu::Vu;

    use super::*;
    use crate::mips::{encode, own_text};
    use crate::reloc::RelocKind;
    use crate::{Cpu, Error, assemble, assemble_source, mips_ext};

    const EE: Mips = Mips { big_endian: false, r5900: true, allegrex: false, vr4300: false, r3000: false };

    fn word(line: &str) -> Result<u32, Error> {
        encode(EE, line, 0).map(|(word, _)| word)
    }

    /// The vector unit's instructions no macro mode has, and the two only it has.
    const MICRO_ONLY: [&str; 18] = [
        "waitp", "xtop", "xitop", "xgkick", "mfp", "esadd", "ersadd", "eleng", "erleng", "eatanxy", "eatanxz", "esum", "esqrt", "ersqrt",
        "ercpr", "esin", "eatan", "eexp",
    ];
    const MACRO_ONLY: [&str; 2] = ["vcallms", "vcallmsr"];

    /// The vector unit's mnemonic of a form: its name without the `v`.
    fn micro(spec: &Spec) -> Option<&str> {
        spec.name.strip_prefix('v').filter(|_| spec.bits >> 25 == COP2 >> 25)
    }

    /// The half of a micro mode pair that the low 25 bits of a macro mode word are: the upper with
    /// a lower `nop` beside it, or the lower under an upper `nop`.
    fn micro_op(low: u32) -> Option<ra_asm_vu::Op> {
        let vu = Vu { vu0: true };
        let upper = vu.pair((u64::from(low) << 32) | 0x8000_033c, 0).map(|pair| pair.upper);
        let lower = vu.pair((0x2ff << 32) | 0x8000_0000 | u64::from(low), 0).map(|pair| pair.lower);
        assert!(upper.is_none() || lower.is_none(), "{low:#x} is both halves");
        upper.or(lower)
    }

    #[test]
    fn the_plain_words() {
        assert_eq!(word("vadd.xyzw $vf1, $vf2, $vf3"), Ok(0x4be3_1068));
        assert_eq!(word("vadd.xyzw vf01, vf02, vf03"), Ok(0x4be3_1068));
        assert_eq!(word("vnop"), Ok(0x4a00_02ff));
        assert_eq!(word("vwaitq"), Ok(0x4a00_03bf));
        assert_eq!(word("qmfc2 $8, $vf1"), Ok(0x4828_0800));
        assert_eq!(word("qmfc2 $8, $1"), Ok(0x4828_0800));
        assert_eq!(word("qmtc2.i $8, $vf1"), Ok(0x48a8_0801));
        assert_eq!(word("cfc2 $2, $vi16"), Ok(0x4842_8000));
        assert_eq!(word("ctc2 $2, $vi16"), Ok(0x48c2_8000));
        assert_eq!(word("vmulax.xyzw $ACC, $vf2, $vf3x"), word("vmulax.xyzw acc, vf02, vf03"));
        assert_eq!(word("vdiv $Q, $vf1x, $vf2y"), Ok(0x4a00_03bc | (2 << 16) | (1 << 11) | (1 << 23)));
        assert_eq!(word("viaddi $vi1, $vi2, -3"), Ok(0x4a00_0032 | (1 << 16) | (2 << 11) | (0x1d << 6)));
        assert_eq!(word("vcallms 0x100"), Ok(0x4a00_0038 | (0x20 << 6)));
        assert_eq!(word("vcallmsr $vi27"), Ok(0x4a00_d839));
        assert_eq!(word("lqc2 $vf3, 0x10($4)"), Ok(0xd883_0010));
        assert_eq!(word("lqc2 $vf3, 0x10($4)"), word("lqc2 0x3, 0x10($4)"));
        assert_eq!(word("plzcw $2, $3"), Ok(0x7060_1004));
        assert_eq!(word("pmfhl.uw $2"), Ok(0x7000_1070));
        assert_eq!(word("pabsw $2, $3"), word("pabsw $2, $zero, $3"));
        assert_eq!(word("pmthi $2"), word("pmthi $zero, $2, $zero"));
        assert_eq!(word("syscall 0x1"), Ok(0x0000_004c));
        assert_eq!(word("cache 0x14, 0x10($4)"), Ok(0xbc94_0010));
        assert_eq!(word("lq $2, 0x20($sp)"), Ok(0x7ba2_0020));
    }

    #[test]
    fn what_is_wrong_is_refused() {
        assert!(matches!(word("vadd $vf1, $vf2, $vf3"), Err(Error::Mnemonic(_))));
        assert!(matches!(word("vadd.wx $vf1, $vf2, $vf3"), Err(Error::Mnemonic(_))));
        assert!(matches!(word("vadd.xyzw $vf1, $vf2, $vf32"), Err(Error::Operands(_))));
        assert!(matches!(word("vaddx.xyzw $vf1, $vf2, $vf3y"), Err(Error::Operands(_))));
        assert!(matches!(word("viadd $vi1, $vi2, $vi16"), Err(Error::Operands(_))));
        assert!(matches!(word("viaddi $vi1, $vi2, 16"), Err(Error::Range(_))));
        assert!(matches!(word("vcallms 0x104"), Err(Error::Range(_))));
        assert!(matches!(word("vcallms 0x40000"), Err(Error::Range(_))));
        assert!(matches!(word("vlqi.xyzw $vf1, ($vi2)"), Err(Error::Operands(_))));
        assert!(matches!(word("vdiv $Q, $vf1, $vf2y"), Err(Error::Operands(_))));
        assert!(matches!(encode(Mips { r5900: false, ..EE }, "vnop", 0), Err(Error::Mnemonic(_))));
    }

    #[test]
    fn a_branch_and_a_symbol() {
        assert_eq!(encode(EE, "bc2t 0x110", 0x100), Ok((0x4901_0003, None)));
        let (word, fixup) = encode(EE, "bc2fl done", 0).unwrap();
        assert_eq!((word, fixup.map(|fixup| fixup.kind)), (0x4902_0000, Some(RelocKind::MipsBranch16)));
        let (word, fixup) = encode(EE, "lqc2 $vf1, %lo(table)($4)", 0).unwrap();
        assert_eq!((word, fixup.map(|fixup| fixup.kind)), (0xd881_0000, Some(RelocKind::MipsLo16)));
    }

    /// Each form's words: the text names every bit and assembles back, and every form but a branch
    /// has a word its text is of.
    #[test]
    fn every_form_names_every_bit() {
        let mut printed = BTreeSet::new();
        for (spec, word) in mips_ext::samples(specs()) {
            let Some(text) = own_text(EE, word) else { continue };
            assert_eq!(encode(EE, &text, 0), Ok((word, None)), "{text}");
            if text.split(['\t', '.']).next() == spec.name.split('.').next() {
                printed.insert(spec.name.as_str());
            }
        }
        let silent: Vec<&str> =
            specs().iter().filter(|spec| !spec.branches()).map(|spec| spec.name.as_str()).filter(|name| !printed.contains(name)).collect();
        assert_eq!(silent, [] as [&str; 0]);
    }

    /// Each form's words against the R5900's decoder: it knows the word by the same name, or as
    /// `cop2`, or not at all, and those it does not know are the ones the module's text lists.
    #[test]
    fn the_decoder_agrees_on_what_it_knows() {
        let mut unknown = BTreeSet::new();
        for (spec, word) in mips_ext::samples(specs()) {
            let Some(instr) = EE.decode(&word.to_le_bytes(), 0) else {
                unknown.insert(spec.name.as_str());
                continue;
            };
            let name = spec.name.split('.').next().unwrap();
            let expected = if micro(spec).is_some() { "cop2" } else { name };
            assert_eq!(instr.mnemonic, expected, "{} is {word:#010x}", spec.name);
            // The decoder's own text of the word is the same word, less the bits it leaves out.
            if matches!(
                name,
                "pabsw"
                    | "pabsh"
                    | "pmfhi"
                    | "pmflo"
                    | "pmthi"
                    | "pmtlo"
                    | "pexeh"
                    | "prevh"
                    | "pexew"
                    | "prot3w"
                    | "pexch"
                    | "pcpyh"
                    | "pexcw"
                    | "lqc2"
                    | "sqc2"
            ) {
                assert_eq!(encode(EE, &instr.text, 0), Ok((word, None)), "{}", instr.text);
            }
        }
        let expected = [
            "bc2f",
            "bc2fl",
            "bc2t",
            "bc2tl",
            "padsbh",
            "pdivbw",
            "pdivuw",
            "pdivw",
            "pext5",
            "phmadh",
            "phmsbh",
            "plzcw",
            "pmaddh",
            "pmadduw",
            "pmaddw",
            "pmfhl.lh",
            "pmfhl.lw",
            "pmfhl.sh",
            "pmfhl.slw",
            "pmfhl.uw",
            "pmsubh",
            "pmsubw",
            "pmthl.lw",
            "pmulth",
            "pmultuw",
            "pmultw",
            "ppac5",
            "pref",
        ];
        assert_eq!(unknown.into_iter().collect::<Vec<_>>(), expected);
    }

    /// The vector unit's decoder is the referee of macro mode: every word of its two halves that a
    /// macro mode instruction can be assembles from its text with a `v` before it, and the text of
    /// the assembler's own form of the word has the same name and lanes.
    #[test]
    fn the_vector_unit_reads_every_operation() {
        let short = (0..0x3c).map(|funct| (0x3f, funct));
        let long = (0..0x80).map(|at| (0x7ff, extended(at) & 0x7ff));
        let mut seen = BTreeSet::new();
        for (mask, code) in short.chain(long) {
            for pattern in [0u32, 0x00a5_2940, 0x01ef_7bc0, 0x0047_1940, 0x01ab_5b40, 0x0126_b2c0, 0x0093_6880] {
                let low = (pattern & 0x01ff_ffff & !mask) | code;
                let Some(op) = micro_op(low) else { continue };
                // A move of no lane is the lower half's `nop`, which macro mode has no use for.
                if op.mnemonic == "nop" && low & 0x7ff != 0x2ff {
                    continue;
                }
                let text = format!("v{}", op.text);
                if MICRO_ONLY.contains(&op.mnemonic.as_str()) {
                    assert!(matches!(word(&text), Err(Error::Mnemonic(_))), "{text}");
                    continue;
                }
                let back = word(&text).unwrap_or_else(|error| panic!("{text}: {error}"));
                match own_text(EE, COP2 | low) {
                    Some(own) => {
                        assert_eq!(back, COP2 | low, "{text}");
                        assert_eq!(word(&own), Ok(back), "{own}");
                        // The name and the lanes of the `dest` mask.
                        assert_eq!(own.split('\t').next(), text.split(' ').next(), "{own} for {text}");
                    }
                    // The word has bits set that the instruction does not read: its text is of
                    // the word without them, which is the same instruction.
                    None => assert_eq!(micro_op(back & 0x01ff_ffff).map(|op| op.text), Some(op.text.clone()), "{text}"),
                }
                seen.insert(format!("v{}", op.mnemonic));
            }
        }
        let ours: BTreeSet<String> = specs().iter().filter(|spec| micro(spec).is_some()).map(|spec| spec.name.clone()).collect();
        let only_ours: Vec<&String> = ours.difference(&seen).collect();
        assert_eq!(only_ours, MACRO_ONLY.iter().collect::<Vec<_>>());
        assert_eq!(seen.difference(&ours).count(), 0, "{:?}", seen.difference(&ours));
    }

    #[test]
    fn a_source_for_the_console() {
        let source = "
            .text
        start:
            lq      $2, 0($4)
            paddw   $2, $2, $3
            qmtc2   $5, $vf1
            vmulx.xyzw $vf2, $vf1, $vf0
            vsqi.xyzw $vf2, ($vi1++)
            bc2t    start
            sq      $2, 0($4)
        ";
        let object = assemble_source(Cpu::PS2, source).unwrap();
        let words: Vec<u32> = object.sections[0].bytes.chunks(4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap())).collect();
        assert_eq!(words.len(), 7);
        assert_eq!(words[5], 0x4901_fffa);
        assert_eq!(Ok(words[3]), assemble(Cpu::PS2, "vmulx.xyzw vf02, vf01, vf00x", 0));
        let texts: Vec<String> =
            words.iter().map(|word| EE.decode(&word.to_le_bytes(), 0).map_or_else(String::new, |instr| instr.mnemonic)).collect();
        assert_eq!(texts, ["lq", "paddw", "qmtc2", "cop2", "cop2", "", "sq"]);
    }
}
