//! The Allegrex of the PSP: the forms its decoder's rows do not spell out. Its integer additions
//! (`ext`, `ins`, `seb`, `seh`, `wsbh`, `wsbw`, `bitrev`, `clz`, `clo`, `max`, `min`, `madd`,
//! `msub`, `rotr` and the rest) are rows of the decoder and assemble from its text.
//!
//! - The VFPU, which the decoder prints as `vfpu0` to `vfpu7` and whose registers it leaves out
//!   of `lv.q`, `sv.q`, `lv.s`, `sv.s`, `mfv` and `mtv`. An operation's name ends in its size,
//!   `.s`, `.p`, `.t` or `.q` for one to four lanes: `vadd.q C000, C010, C020`,
//!   `vdot.t S000, C010, C020`, `vmmul.q M000, M100, M200`, `vtfm4.q C000, M100, C020`,
//!   `vrot.p C000, S100, [c,s]`, `vcmp.q LT, C000, C010`, `vcst.s S000, VFPU_PI`,
//!   `viim.s S000, -3`, `vfim.s S000, 1.5`, `lv.q C000, 0x10($4)`, `sv.q C000, 0x10($4), wb`,
//!   `mfv $2, S000`, `mfvc $2, VFPU_CC`, `bvt 0, target`.
//! - A register: the single `S` with its matrix, column and row; the column `C` with its matrix,
//!   column and first row, or the row `R` with its matrix, row and first column; the matrix `M`
//!   with its number, first column and first row, or its transpose `E`.
//! - The prefixes: `vpfxs [x,-y,|z|,1/2]` and `vpfxt` give each lane of a source a lane, its
//!   magnitude, its negation or a constant (`0`, `1`, `2`, `1/2`, `3`, `1/3`, `1/4`, `1/6`);
//!   `vpfxd [0:1,-1:1,m,_]` clamps a lane of the result, leaves it unwritten (`m`) or writes it as
//!   it comes (`_`). Each also takes its bits as a number.
//! - The FPU's operations on singles, which the decoder prints as `cop1.s`: `add.s $f0, $f1, $f2`,
//!   `sqrt.s`, `cvt.w.s`, `cvt.s.w`, `c.lt.s $f1, $f2` and the rest.
//! - The bits the decoder's text leaves out: the code of `syscall`, `break` and the conditional
//!   traps, and the operation of `cache`.

use std::sync::LazyLock;

use crate::mips_ext::{Arg, Compares, Spec};

const RS: Arg = Arg::Gpr(21);
const RT: Arg = Arg::Gpr(16);

/// The sizes of a VFPU operation: the end of its name, its bits 7 and 15, and its lanes.
const SIZES: [(&str, u32, u8); 4] = [("s", 0, 1), ("p", 0x80, 2), ("t", 0x8000, 3), ("q", 0x8080, 4)];

/// The vector operands of `n` lanes: the destination, and the two sources.
const fn vd(n: u8) -> Arg {
    Arg::Vec { lo: 0, n }
}

const fn vs(n: u8) -> Arg {
    Arg::Vec { lo: 8, n }
}

const fn vt(n: u8) -> Arg {
    Arg::Vec { lo: 16, n }
}

const fn md(n: u8) -> Arg {
    Arg::Mat { lo: 0, n, flip: false }
}

const fn ms(n: u8) -> Arg {
    Arg::Mat { lo: 8, n, flip: false }
}

const fn imm(lo: u8, width: u8) -> Arg {
    Arg::Imm { lo, width, signed: false }
}

/// The forms of `name` in each of `sizes`, a form's operands made from its lanes.
fn sized(table: &mut Vec<Spec>, name: &str, bits: u32, sizes: &str, args: impl Fn(u8) -> Vec<Arg>) {
    for (suffix, size, n) in SIZES {
        if sizes.contains(suffix) {
            table.push(Spec::new(format!("{name}.{suffix}"), bits | size, &args(n)));
        }
    }
}

const ALL: &str = "sptq";
const LONG: &str = "ptq";

/// The operations on two vectors, and the compares.
fn arithmetic(table: &mut Vec<Spec>) {
    let three = |n| vec![vd(n), vs(n), vt(n)];
    let to_single = |n| vec![vd(1), vs(n), vt(n)];
    sized(table, "vadd", 0x6000_0000, ALL, three);
    sized(table, "vsub", 0x6080_0000, ALL, three);
    sized(table, "vsbn", 0x6100_0000, "s", three);
    sized(table, "vdiv", 0x6380_0000, ALL, three);
    sized(table, "vmul", 0x6400_0000, ALL, three);
    sized(table, "vdot", 0x6480_0000, LONG, to_single);
    sized(table, "vscl", 0x6500_0000, LONG, |n| vec![vd(n), vs(n), vt(1)]);
    sized(table, "vhdp", 0x6600_0000, LONG, to_single);
    sized(table, "vcrs", 0x6680_0000, "t", three);
    sized(table, "vdet", 0x6700_0000, "p", to_single);
    // `vcmp`: a condition that reads nothing, one register, or two.
    sized(table, "vcmp", 0x6c00_0000, ALL, |_| vec![Arg::Cond(Compares::Nothing)]);
    sized(table, "vcmp", 0x6c00_0000, ALL, |n| vec![Arg::Cond(Compares::One), vs(n)]);
    sized(table, "vcmp", 0x6c00_0000, ALL, |n| vec![Arg::Cond(Compares::Two), vs(n), vt(n)]);
    sized(table, "vmin", 0x6d00_0000, ALL, three);
    sized(table, "vmax", 0x6d80_0000, ALL, three);
    sized(table, "vscmp", 0x6e80_0000, ALL, three);
    sized(table, "vsge", 0x6f00_0000, ALL, three);
    sized(table, "vslt", 0x6f80_0000, ALL, three);
}

/// The operations on one vector: opcode `0x34`, the group in bits 21 to 25 and the operation in
/// bits 16 to 20.
fn unary(table: &mut Vec<Spec>) {
    let at = |group: u32, operation: u32| 0xd000_0000 | (group << 21) | (operation << 16);
    let two = |n| vec![vd(n), vs(n)];
    let one = |n| vec![vd(n)];
    // A result half as long as its operand, twice as long, and of one lane.
    let halved = |n| vec![vd(n / 2), vs(n)];
    let doubled = |n| vec![vd(n * 2), vs(n)];
    let to_single = |n| vec![vd(1), vs(n)];
    for (operation, name) in [(0, "vmov"), (1, "vabs"), (2, "vneg"), (4, "vsat0"), (5, "vsat1")] {
        sized(table, name, at(0, operation), ALL, two);
    }
    sized(table, "vidt", at(0, 3), "pq", one);
    sized(table, "vzero", at(0, 6), ALL, one);
    sized(table, "vone", at(0, 7), ALL, one);
    for (operation, name) in (16..).zip(["vrcp", "vrsq", "vsin", "vcos", "vexp2", "vlog2", "vsqrt", "vasin", "vnrcp"]) {
        sized(table, name, at(0, operation), ALL, two);
    }
    sized(table, "vnsin", at(0, 26), ALL, two);
    sized(table, "vrexp2", at(0, 28), ALL, two);
    // The random numbers, and the conversions between the widths of a lane.
    sized(table, "vrnds", at(1, 0), "s", |n| vec![vs(n)]);
    sized(table, "vrndi", at(1, 1), ALL, one);
    sized(table, "vrndf1", at(1, 2), ALL, one);
    sized(table, "vrndf2", at(1, 3), ALL, one);
    sized(table, "vf2h", at(1, 18), "pq", halved);
    sized(table, "vh2f", at(1, 19), "sp", doubled);
    sized(table, "vsbz", at(1, 22), "s", two);
    sized(table, "vlgb", at(1, 23), "s", two);
    sized(table, "vuc2i", at(1, 24), "s", |n| vec![vd(4), vs(n)]);
    sized(table, "vc2i", at(1, 25), "s", |n| vec![vd(4), vs(n)]);
    sized(table, "vus2i", at(1, 26), "sp", doubled);
    sized(table, "vs2i", at(1, 27), "sp", doubled);
    sized(table, "vi2uc", at(1, 28), "q", to_single);
    sized(table, "vi2c", at(1, 29), "q", to_single);
    sized(table, "vi2us", at(1, 30), "pq", halved);
    sized(table, "vi2s", at(1, 31), "pq", halved);
    // The sorts, the butterflies, the sums and the colours.
    sized(table, "vsrt1", at(2, 0), "q", two);
    sized(table, "vsrt2", at(2, 1), "q", two);
    sized(table, "vbfy1", at(2, 2), "pq", two);
    sized(table, "vbfy2", at(2, 3), "q", two);
    sized(table, "vocp", at(2, 4), ALL, two);
    sized(table, "vsocp", at(2, 5), "sp", doubled);
    sized(table, "vfad", at(2, 6), LONG, to_single);
    sized(table, "vavg", at(2, 7), LONG, to_single);
    sized(table, "vsrt3", at(2, 8), "q", two);
    sized(table, "vsrt4", at(2, 9), "q", two);
    sized(table, "vsgn", at(2, 10), ALL, two);
    table.push(Spec::new("vmfvc", at(2, 16) | 0x8000, &[vd(1), Arg::Ctl { lo: 8 }]));
    table.push(Spec::new("vmtvc", at(2, 17) | 0x80, &[Arg::Ctl { lo: 0 }, vs(1)]));
    for (operation, name) in [(25, "vt4444"), (26, "vt5551"), (27, "vt5650")] {
        sized(table, name, at(2, operation), "q", halved);
    }
    sized(table, "vcst", at(3, 0), ALL, |n| vec![vd(n), Arg::Const]);
    // The conversions between singles and words, with a scale of two to the operand.
    for (group, name) in (16..).zip(["vf2in", "vf2iz", "vf2iu", "vf2id", "vi2f"]) {
        sized(table, name, at(group, 0), ALL, |n| vec![vd(n), vs(n), imm(16, 5)]);
    }
    sized(table, "vcmovt", at(21, 0), ALL, |n| vec![vd(n), vs(n), imm(16, 3)]);
    sized(table, "vcmovf", at(21, 8), ALL, |n| vec![vd(n), vs(n), imm(16, 3)]);
    sized(table, "vwbn", at(24, 0), "s", |n| vec![vd(n), vs(n), imm(16, 8)]);
}

/// The prefixes and the immediates: opcode `0x37`.
fn prefixes(table: &mut Vec<Spec>) {
    table.push(Spec::new("vpfxs", 0xdc00_0000, &[Arg::Source]));
    table.push(Spec::new("vpfxt", 0xdd00_0000, &[Arg::Source]));
    table.push(Spec::new("vpfxd", 0xde00_0000, &[Arg::Sink]));
    table.push(Spec::new("viim.s", 0xdf00_0000, &[vt(1), Arg::Imm { lo: 0, width: 16, signed: true }]));
    table.push(Spec::new("vfim.s", 0xdf80_0000, &[vt(1), Arg::Half]));
}

/// The operations on matrices: opcode `0x3c`.
fn matrices(table: &mut Vec<Spec>) {
    // The product's first source has its transpose bit inverted in the word.
    sized(table, "vmmul", 0xf000_0000, LONG, |n| vec![md(n), Arg::Mat { lo: 8, n, flip: true }, Arg::Mat { lo: 16, n, flip: false }]);
    // A vector through a matrix: the whole of it, or, as `vhtfm`, with a one past its last lane,
    // which the size bits count out.
    for (name, bits, n) in [
        ("vhtfm2.p", 0xf080_0000, 2),
        ("vtfm2.p", 0xf080_0080, 2),
        ("vhtfm3.t", 0xf100_0080, 3),
        ("vtfm3.t", 0xf100_8000, 3),
        ("vhtfm4.q", 0xf180_8000, 4),
        ("vtfm4.q", 0xf180_8080, 4),
    ] {
        table.push(Spec::new(name, bits, &[vd(n), ms(n), vt(n)]));
    }
    sized(table, "vmscl", 0xf200_0000, LONG, |n| vec![md(n), ms(n), vt(1)]);
    sized(table, "vcrsp", 0xf280_0000, "t", |n| vec![vd(n), vs(n), vt(n)]);
    sized(table, "vqmul", 0xf280_0000, "q", |n| vec![vd(n), vs(n), vt(n)]);
    sized(table, "vmmov", 0xf380_0000, LONG, |n| vec![md(n), ms(n)]);
    sized(table, "vmidt", 0xf383_0000, LONG, |n| vec![md(n)]);
    sized(table, "vmzero", 0xf386_0000, LONG, |n| vec![md(n)]);
    sized(table, "vmone", 0xf387_0000, LONG, |n| vec![md(n)]);
    sized(table, "vrot", 0xf3a0_0000, LONG, |n| vec![vd(n), vs(1), Arg::Rot { n }]);
}

/// Between the VFPU, the general registers and memory, its branches, and the words that wait.
fn moves(table: &mut Vec<Spec>) {
    let cop2 = 0x12 << 26;
    table.push(Spec::new("mfv", cop2 | (3 << 21), &[RT, vd(1)]));
    table.push(Spec::new("mtv", cop2 | (7 << 21), &[RT, vd(1)]));
    table.push(Spec::new("mfvc", cop2 | (3 << 21) | 0x80, &[RT, Arg::Ctl { lo: 0 }]));
    table.push(Spec::new("mtvc", cop2 | (7 << 21) | 0x80, &[RT, Arg::Ctl { lo: 0 }]));
    for (kind, name) in (0..).zip(["bvf", "bvt", "bvfl", "bvtl"]) {
        table.push(Spec::new(name, cop2 | (8 << 21) | (kind << 16), &[imm(18, 3), Arg::Target]));
    }
    let memory = Arg::Mem { low: 2 };
    let (single, quad) = (Arg::Split { n: 1 }, Arg::Split { n: 4 });
    table.push(Spec::new("lv.s", 0x32 << 26, &[single, memory]));
    table.push(Spec::new("sv.s", 0x3a << 26, &[single, memory]));
    table.push(Spec::new("lv.q", 0x36 << 26, &[quad, memory]));
    table.push(Spec::new("sv.q", 0x3e << 26, &[quad, memory]));
    // A store past the cache.
    table.push(Spec::new("sv.q", (0x3e << 26) | 2, &[quad, memory, Arg::Lit("wb")]));
    // The unaligned halves of a quad.
    table.push(Spec::new("lvl.q", 0x35 << 26, &[quad, memory]));
    table.push(Spec::new("lvr.q", (0x35 << 26) | 2, &[quad, memory]));
    table.push(Spec::new("svl.q", 0x3d << 26, &[quad, memory]));
    table.push(Spec::new("svr.q", (0x3d << 26) | 2, &[quad, memory]));
    table.push(Spec::new("vnop", 0xffff_0000, &[]));
    table.push(Spec::new("vsync", 0xffff_0320, &[]));
    table.push(Spec::new("vflush", 0xffff_040d, &[]));
}

/// The FPU's operations on singles and its one conversion from a word.
fn fpu(table: &mut Vec<Spec>) {
    let single = (0x11 << 26) | (16 << 21);
    let (fd, fs, ft) = (Arg::Fpr(6), Arg::Fpr(11), Arg::Fpr(16));
    for (funct, name) in (0..).zip(["add.s", "sub.s", "mul.s", "div.s"]) {
        table.push(Spec::new(name, single | funct, &[fd, fs, ft]));
    }
    for (funct, name) in [
        (0x04, "sqrt.s"),
        (0x05, "abs.s"),
        (0x06, "mov.s"),
        (0x07, "neg.s"),
        (0x0c, "round.w.s"),
        (0x0d, "trunc.w.s"),
        (0x0e, "ceil.w.s"),
        (0x0f, "floor.w.s"),
        (0x24, "cvt.w.s"),
    ] {
        table.push(Spec::new(name, single | funct, &[fd, fs]));
    }
    table.push(Spec::new("cvt.s.w", (0x11 << 26) | (20 << 21) | 0x20, &[fd, fs]));
    let conditions = ["f", "un", "eq", "ueq", "olt", "ult", "ole", "ule", "sf", "ngle", "seq", "ngl", "lt", "nge", "le", "ngt"];
    for (funct, condition) in (0x30..).zip(conditions) {
        table.push(Spec::new(format!("c.{condition}.s"), single | funct, &[fs, ft]));
    }
}

/// The bits the decoder's text has no place for.
fn system(table: &mut Vec<Spec>) {
    table.push(Spec::new("syscall", 0x0c, &[imm(6, 20)]));
    table.push(Spec::new("break", 0x0d, &[imm(6, 20)]));
    for (name, funct) in [("tge", 0x30), ("tgeu", 0x31), ("tlt", 0x32), ("tltu", 0x33), ("teq", 0x34), ("tne", 0x36)] {
        table.push(Spec::new(name, funct, &[RS, RT, imm(6, 10)]));
    }
    table.push(Spec::new("cache", 0x2f << 26, &[imm(16, 5), Arg::Mem { low: 0 }]));
}

static SPECS: LazyLock<Vec<Spec>> = LazyLock::new(|| {
    let mut table = Vec::new();
    arithmetic(&mut table);
    unary(&mut table);
    prefixes(&mut table);
    matrices(&mut table);
    moves(&mut table);
    fpu(&mut table);
    system(&mut table);
    table
});

/// The forms of the Allegrex beside its decoder's rows.
pub(crate) fn specs() -> &'static [Spec] {
    &SPECS
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ra_asm_arch::Arch;
    use ra_asm_mips::Mips;

    use super::*;
    use crate::mips::{encode, own_text};
    use crate::reloc::RelocKind;
    use crate::{Cpu, Error, assemble_source, mips_ext};

    const PSP: Mips = Mips { big_endian: false, r5900: false, allegrex: true, vr4300: false, r3000: false };

    fn word(line: &str) -> Result<u32, Error> {
        encode(PSP, line, 0).map(|(word, _)| word)
    }

    const S: u32 = 0;
    const P: u32 = 0x80;
    const T: u32 = 0x8000;
    const Q: u32 = 0x8080;

    /// An operation's word as the lift's tests make it: the operation, its size, and `vd`, `vs`
    /// and `vt`, where a form that takes a number has it in `vt`, and `vcmp` its condition in `vd`.
    const fn vop(base: u32, size: u32, vd: u32, vs: u32, vt: u32) -> u32 {
        base | size | (vt << 16) | (vs << 8) | vd
    }

    /// `op` of the register `reg` at `offset($sp)`.
    const fn vmem(op: u32, reg: u32, offset: i16, high: u32) -> u32 {
        (op << 26) | (29 << 21) | ((reg & 0x1f) << 16) | (offset as u16 as u32) | high
    }

    /// The words the lift's tests of the VFPU run, which its interpreter gives their meaning, each
    /// with the text it has here.
    const WORDS: &[(u32, &str)] = &[
        (vop(0x6000_0000, Q, 2, 0, 1), "vadd.q\tC020, C000, C010"),
        (vop(0x6080_0000, S, 3, 0, 1), "vsub.s\tS030, S000, S010"),
        (vop(0x6380_0000, S, 3, 1, 0), "vdiv.s\tS030, S010, S000"),
        (vop(0x6400_0000, T, 3, 0, 1), "vmul.t\tC030, C000, C010"),
        (vop(0x6500_0000, P, 3, 0, 1), "vscl.p\tC030, C000, S010"),
        (vop(0x6680_0000, T, 2, 0, 1), "vcrs.t\tC020, C000, C010"),
        (vop(0x6c00_0000, Q, 2, 0, 3), "vcmp.q\tLT, C000, C030"),
        (vop(0x6c00_0000, Q, 1, 0, 3), "vcmp.q\tEQ, C000, C030"),
        (vop(0x6d00_0000, Q, 2, 0, 3), "vmin.q\tC020, C000, C030"),
        (vop(0x6d80_0000, Q, 2, 0, 3), "vmax.q\tC020, C000, C030"),
        (vop(0x6e80_0000, Q, 2, 0, 3), "vscmp.q\tC020, C000, C030"),
        (vop(0x6f00_0000, Q, 2, 0, 3), "vsge.q\tC020, C000, C030"),
        (vop(0x6f80_0000, Q, 2, 0, 3), "vslt.q\tC020, C000, C030"),
        (vop(0xd000_0000, T, 3, 0x20, 0), "vmov.t\tC030, R000"),
        (vop(0xd000_0000, S, 3, 32, 0), "vmov.s\tS030, S001"),
        (vop(0xd001_0000, Q, 2, 3, 0), "vabs.q\tC020, C030"),
        (vop(0xd002_0000, S, 2, 3, 0), "vneg.s\tS020, S030"),
        (vop(0xd003_0000, Q, 2, 0, 0), "vidt.q\tC020"),
        (vop(0xd003_0000, P, 1, 0, 0), "vidt.p\tC010"),
        (vop(0xd004_0000, Q, 2, 3, 0), "vsat0.q\tC020, C030"),
        (vop(0xd005_0000, Q, 2, 3, 0), "vsat1.q\tC020, C030"),
        (vop(0xd006_0000, T, 2, 0, 0), "vzero.t\tC020"),
        (vop(0xd007_0000, P, 2, 0, 0), "vone.p\tC020"),
        (vop(0xd042_0000, Q, 2, 0, 0), "vbfy1.q\tC020, C000"),
        (vop(0xd043_0000, Q, 2, 0, 0), "vbfy2.q\tC020, C000"),
        (vop(0xd060_0000, S, 2, 0, 9), "vcst.s\tS020, VFPU_PI"),
        (vop(0xd060_0000, Q, 3, 0, 10), "vcst.q\tC030, VFPU_E"),
        (vop(0xd200_0000, S, 2, 3, 31), "vf2in.s\tS020, S030, 0x1f"),
        (vop(0xd220_0000, S, 2, 3, 4), "vf2iz.s\tS020, S030, 0x4"),
        (vop(0xd240_0000, S, 2, 35, 0), "vf2iu.s\tS020, S031, 0x0"),
        (vop(0xd260_0000, S, 2, 3, 0), "vf2id.s\tS020, S030, 0x0"),
        (vop(0xd280_0000, P, 2, 3, 2), "vi2f.p\tC020, C030, 0x2"),
        (vop(0xd2a0_0000, Q, 2, 1, 6), "vcmovt.q\tC020, C010, 0x6"),
        (vop(0xd2a8_0000, S, 2, 1, 5), "vcmovf.s\tS020, S010, 0x5"),
        (vop(0xf200_0000, Q, 4, 0, 1), "vmscl.q\tM100, M000, S010"),
        (vop(0xf380_0000, Q, 4, 0, 0), "vmmov.q\tM100, M000"),
        (vop(0xf383_0000, Q, 4, 0, 0), "vmidt.q\tM100"),
        (vop(0xf386_0000, Q, 4, 0, 0), "vmzero.q\tM100"),
        (vop(0xf387_0000, Q, 0x20, 0, 0), "vmone.q\tE000"),
        (0xdc01_00e5, "vpfxs\t[-y,y,z,w]"),
        (0xdc00_88e4, "vpfxs\t[x,y,z,1/6]"),
        (0xdc00_02e4, "vpfxs\t[x,|y|,z,w]"),
        (0xdd00_11e4, "vpfxt\t[3,y,z,w]"),
        (0xdd02_00e4, "vpfxt\t[x,-y,z,w]"),
        (0xde00_0200, "vpfxd\t[_,m,_,_]"),
        (0xde00_0030, "vpfxd\t[_,_,-1:1,_]"),
        (0xde00_0001, "vpfxd\t[0:1,_,_,_]"),
        (0xdf03_ffff, "viim.s\tS030, -0x1"),
        (0xdf82_3e00, "vfim.s\tS020, 0x3e00"),
        (0x486b_0062, "mfv\t$11, S023"),
        (0x48ec_0021, "mtv\t$12, S011"),
        (vmem(54, 0x24, -32, 1), "lv.q\tR100, -0x20($sp)"),
        (vmem(54, 2, -32, 0), "lv.q\tC020, -0x20($sp)"),
        (vmem(50, 98, -16, 3), "lv.s\tS023, -0x10($sp)"),
        (vmem(62, 1, -32, 0), "sv.q\tC010, -0x20($sp)"),
        (vmem(62, 0x20, -48, 1), "sv.q\tR000, -0x30($sp)"),
        (vmem(58, 0, -16, 0), "sv.s\tS000, -0x10($sp)"),
        (0xffff_0000, "vnop"),
        (0xffff_0320, "vsync"),
        (0xffff_040d, "vflush"),
    ];

    #[test]
    fn the_words_the_lift_runs() {
        for &(word, text) in WORDS {
            assert_eq!(own_text(PSP, word).as_deref(), Some(text), "{word:#010x}");
            assert_eq!(encode(PSP, text, 0), Ok((word, None)), "{text}");
        }
    }

    #[test]
    fn the_other_forms() {
        assert_eq!(word("vfim.s S020, 1.5"), Ok(0xdf82_3e00));
        assert_eq!(word("vfim.s S020, -2.0"), Ok(0xdf82_c000));
        assert_eq!(word("vpfxs 0x100e5"), word("vpfxs [-y,y,z,w]"));
        assert_eq!(word("vpfxs [x,y]"), word("vpfxs [x,y,z,w]"));
        assert_eq!(word("vadd.q c020, c000, c010"), word("vadd.q C020, C000, C010"));
        assert_eq!(word("vcmp.q FL"), Ok(0x6c00_8080));
        assert_eq!(word("vcmp.s EZ, S010"), Ok(0x6c00_0108));
        assert_eq!(word("vcst.s S020, 9"), word("vcst.s S020, VFPU_PI"));
        assert_eq!(word("vrot.p C000, S100, [c,s]"), Ok(0xf3a4_0480));
        assert_eq!(word("vrot.t C000, S100, [c,-s,-s]"), Ok(0xf3b0_8400));
        assert_eq!(word("vmmul.q M000, M100, M200"), Ok(0xf008_a480));
        assert_eq!(word("vmmul.q M000, E100, M200"), Ok(0xf008_8480));
        assert_eq!(word("vtfm4.q C000, M100, C020"), Ok(0xf182_8480));
        assert_eq!(word("vhtfm4.q C000, M100, C020"), Ok(0xf182_8400));
        assert_eq!(word("vdot.t S000, C010, C020"), Ok(0x6482_8100));
        assert_eq!(word("sv.q C000, 0x10($4), wb"), Ok(0xf880_0012));
        assert_eq!(word("lvl.q C000, 0x10($4)"), Ok(0xd480_0010));
        assert_eq!(word("svr.q C000, 0x10($4)"), Ok(0xf480_0012));
        assert_eq!(word("mfvc $2, VFPU_CC"), Ok(0x4862_0083));
        assert_eq!(word("mtvc $2, 131"), Ok(0x48e2_0083));
        assert_eq!(word("add.s $f0, $f12, $f14"), Ok(0x460e_6000));
        assert_eq!(word("c.lt.s $f12, $f14"), Ok(0x460e_603c));
        assert_eq!(word("cvt.s.w $f2, $f4"), Ok(0x4680_20a0));
        assert_eq!(word("syscall 0x2015"), Ok(0x0008_054c));
        assert_eq!(word("seb $2, $3"), Ok(0x7c03_1420));
        assert_eq!(word("max $2, $3, $4"), Ok(0x0064_102c));
    }

    #[test]
    fn what_is_wrong_is_refused() {
        assert!(matches!(word("vadd.q C020, C000, S010"), Err(Error::Operands(_))));
        assert!(matches!(word("vadd.q C020, C000, C011"), Err(Error::Operands(_))));
        assert!(matches!(word("vadd.x C020, C000, C010"), Err(Error::Mnemonic(_))));
        assert!(matches!(word("vcrs.q C020, C000, C010"), Err(Error::Mnemonic(_))));
        assert!(matches!(word("vcmp.q EQ, C000"), Err(Error::Operands(_))));
        assert!(matches!(word("lv.q C000, 0x11($4)"), Err(Error::Range(_))));
        assert!(matches!(word("lv.q C002, 0x10($4)"), Err(Error::Range(_))));
        assert!(matches!(word("vfim.s S000, 0.1"), Err(Error::Range(_))));
        assert!(matches!(word("viim.s S000, 0x8000"), Err(Error::Range(_))));
        assert!(matches!(word("vrot.p C000, S100, [c,c]"), Err(Error::Operands(_))));
        assert!(matches!(encode(Mips { allegrex: false, ..PSP }, "vnop", 0), Err(Error::Mnemonic(_))));
    }

    #[test]
    fn a_branch_and_a_symbol() {
        assert_eq!(encode(PSP, "bvt 4, 0x110", 0x100), Ok((0x4911_0003, None)));
        let (word, fixup) = encode(PSP, "bvfl 0, done", 0).unwrap();
        assert_eq!((word, fixup.map(|fixup| fixup.kind)), (0x4902_0000, Some(RelocKind::MipsBranch16)));
    }

    /// Each form's words: the text names every bit and assembles back, and every form but a branch
    /// has a word its text is of.
    #[test]
    fn every_form_names_every_bit() {
        let mut printed = BTreeSet::new();
        for (at, (spec, word)) in mips_ext::samples(specs()).into_iter().enumerate() {
            let Some(text) = own_text(PSP, word) else { continue };
            assert_eq!(encode(PSP, &text, 0), Ok((word, None)), "{text}");
            if text.split('\t').next() == Some(spec.name.as_str()) {
                printed.insert(at / 8);
            }
        }
        let silent: Vec<&str> = specs()
            .iter()
            .enumerate()
            .filter(|(at, spec)| !spec.branches() && !printed.contains(at))
            .map(|(_, spec)| spec.name.as_str())
            .collect();
        assert_eq!(silent, [] as [&str; 0]);
    }

    /// Each form's words against the Allegrex's decoder: it knows the word by the same name, or by
    /// the name of its group, or not at all, and those it does not know are the ones listed here.
    #[test]
    fn the_decoder_agrees_on_what_it_knows() {
        let mut unknown = BTreeSet::new();
        for (spec, word) in mips_ext::samples(specs()) {
            let Some(instr) = PSP.decode(&word.to_le_bytes(), 0) else {
                unknown.insert(spec.name.as_str());
                continue;
            };
            let expected = match word >> 26 {
                0x18 => "vfpu0",
                0x19 => "vfpu1",
                0x1b => "vfpu3",
                0x34 => "vfpu4",
                0x37 => "vfpu5",
                0x3c => "vfpu6",
                0x3f => "vfpu7",
                0x11 if (word >> 21) & 0x1f == 16 => "cop1.s",
                0x11 => "cop1.w",
                _ => spec.name.as_str(),
            };
            assert_eq!(instr.mnemonic, expected, "{} is {word:#010x}", spec.name);
            // A load or store: the decoder's text has the base and the offset, and not the register.
            if matches!(word >> 26, 0x32 | 0x36 | 0x3a | 0x3e) {
                assert_eq!(encode(PSP, &instr.text, 0), Ok((word & !(0x1f << 16), None)), "{}", instr.text);
            }
            // A move: the general register.
            if matches!(expected, "mfv" | "mtv") {
                assert_eq!(encode(PSP, &instr.text, 0), Ok((word & !0x7f, None)), "{}", instr.text);
            }
        }
        let expected = ["bvf", "bvfl", "bvt", "bvtl", "lvl.q", "lvr.q", "mfvc", "mtvc", "svl.q", "svr.q"];
        assert_eq!(unknown.into_iter().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_source_for_the_console() {
        let source = "
            .text
        start:
            lv.q    C000, 0($4)
            vpfxt   [1/2,1/2,1/2,1/2]
            vmul.q  C010, C000, C000
            vdot.q  S020, C010, C010
            mfv     $2, S020
            bvt     0, start
            sv.q    C010, 0x10($4)
            ext     $2, $2, 0x4, 0x7
        ";
        let object = assemble_source(Cpu::PSP, source).unwrap();
        let words: Vec<u32> = object.sections[0].bytes.chunks(4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap())).collect();
        assert_eq!(words.len(), 8);
        assert_eq!(words[5], 0x4901_fffa);
        let names: Vec<String> =
            words.iter().map(|word| PSP.decode(&word.to_le_bytes(), 0).map_or_else(String::new, |instr| instr.mnemonic)).collect();
        assert_eq!(names, ["lv.q", "vfpu5", "vfpu1", "vfpu1", "mfv", "", "sv.q", "ext"]);
    }
}
