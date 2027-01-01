//! MIPS: the rows of `ra-asm-mips` read the other way. A line is matched to the rows of its
//! mnemonic, each operand fills the field the decoder printed it from, and the row's fixed bits
//! and the fields make the word.
//!
//! The decoder's text leaves some bits of some words out: the function of an FPU operation, the
//! operation of `cache`, the code of `syscall`, `break` and the conditional traps. For the VR4300 the assembler has rows
//! of its own ([`own_text`]) that name them, so such a word can be written too.
//!
//! The R5900 and the Allegrex have forms of the assembler's own as well, in `mips_r5900` and
//! `mips_allegrex`: what their decoders leave out of the text, print under a group's name (`cop2`,
//! `vfpu0`) or have no row for. A line goes to the decoder's rows first and to those forms after,
//! and [`own_text`] is a word's text by them.

use std::sync::LazyLock;

use ra_asm_machine::{Field, Flow, Kind, Machine, Row, Table};
use ra_asm_mips::Mips;

use crate::Error;
use crate::mips_ext::{self, Spec};
use crate::reloc::{Fixup, RelocKind};
use crate::text::{self, Expr};
use crate::{mips_allegrex, mips_r5900};

/// The names a general register has beside the decoder's: its number, and its name in the calling
/// convention.
const ALIASES: [&str; 32] = [
    "$zero", "$at", "$v0", "$v1", "$a0", "$a1", "$a2", "$a3", "$t0", "$t1", "$t2", "$t3", "$t4", "$t5", "$t6", "$t7", "$s0", "$s1", "$s2",
    "$s3", "$s4", "$s5", "$s6", "$s7", "$t8", "$t9", "$k0", "$k1", "$gp", "$sp", "$fp", "$ra",
];

const RS: Field = Field { name: "rs", lo: 21, width: 5, signed: false, kind: Kind::Reg };
const RT: Field = Field { name: "rt", lo: 16, width: 5, signed: false, kind: Kind::Reg };
const FS: Field = Field { name: "fs", lo: 11, width: 5, signed: false, kind: Kind::Imm };
const FT: Field = Field { name: "ft", lo: 16, width: 5, signed: false, kind: Kind::Imm };
const FD: Field = Field { name: "fd", lo: 6, width: 5, signed: false, kind: Kind::Imm };
/// The 20 bits `syscall` and `break` leave to the program.
const CODE: Field = Field { name: "code", lo: 6, width: 20, signed: false, kind: Kind::Imm };
/// The 10 bits a conditional trap leaves to the program: a compiler's divide says there why it trapped.
const TRAP_CODE: Field = Field { name: "code", lo: 6, width: 10, signed: false, kind: Kind::Imm };
/// What `cache` does, and to which cache.
const CACHE_OP: Field = Field { name: "op", lo: 16, width: 5, signed: false, kind: Kind::Imm };
const OFFSET: Field = Field { name: "offset", lo: 0, width: 16, signed: true, kind: Kind::Mem { base: "rs", bits: 32 } };

const fn own(name: &'static str, mask: u32, bits: u32, fields: &'static [Field]) -> Row {
    Row { name, mask, bits, fields, flow: Flow::Next, outlined: false, sem: None }
}

/// An FPU operation: `COP1`, the format, the function, and `zero`, the bits of the fields the form
/// leaves at zero.
const fn fpu(name: &'static str, format: u32, funct: u32, zero: u32, fields: &'static [Field]) -> Row {
    own(name, 0xffe0_003f | zero, (0x11 << 26) | (format << 21) | funct, fields)
}

/// An FPU operation on singles and on doubles.
macro_rules! both {
    ($name:literal, $funct:expr, $zero:expr, $fields:expr) => {
        [fpu(concat!($name, ".s"), 16, $funct, $zero, $fields), fpu(concat!($name, ".d"), 17, $funct, $zero, $fields)]
    };
}

const NO_FT: u32 = 0x1f_0000;
const NO_FD: u32 = 0x7c0;
const THREE: &[Field] = &[FD, FS, FT];
const TWO: &[Field] = &[FD, FS];
const COMPARE: &[Field] = &[FS, FT];
const TRAP: &[Field] = &[RS, RT, TRAP_CODE];

/// The FPU of MIPS III in both its formats.
const BOTH: &[[Row; 2]] = &[
    both!("add", 0x00, 0, THREE),
    both!("sub", 0x01, 0, THREE),
    both!("mul", 0x02, 0, THREE),
    both!("div", 0x03, 0, THREE),
    both!("sqrt", 0x04, NO_FT, TWO),
    both!("abs", 0x05, NO_FT, TWO),
    both!("mov", 0x06, NO_FT, TWO),
    both!("neg", 0x07, NO_FT, TWO),
    both!("round.l", 0x08, NO_FT, TWO),
    both!("trunc.l", 0x09, NO_FT, TWO),
    both!("ceil.l", 0x0a, NO_FT, TWO),
    both!("floor.l", 0x0b, NO_FT, TWO),
    both!("round.w", 0x0c, NO_FT, TWO),
    both!("trunc.w", 0x0d, NO_FT, TWO),
    both!("ceil.w", 0x0e, NO_FT, TWO),
    both!("floor.w", 0x0f, NO_FT, TWO),
    both!("cvt.w", 0x24, NO_FT, TWO),
    both!("cvt.l", 0x25, NO_FT, TWO),
    both!("c.f", 0x30, NO_FD, COMPARE),
    both!("c.un", 0x31, NO_FD, COMPARE),
    both!("c.eq", 0x32, NO_FD, COMPARE),
    both!("c.ueq", 0x33, NO_FD, COMPARE),
    both!("c.olt", 0x34, NO_FD, COMPARE),
    both!("c.ult", 0x35, NO_FD, COMPARE),
    both!("c.ole", 0x36, NO_FD, COMPARE),
    both!("c.ule", 0x37, NO_FD, COMPARE),
    both!("c.sf", 0x38, NO_FD, COMPARE),
    both!("c.ngle", 0x39, NO_FD, COMPARE),
    both!("c.seq", 0x3a, NO_FD, COMPARE),
    both!("c.ngl", 0x3b, NO_FD, COMPARE),
    both!("c.lt", 0x3c, NO_FD, COMPARE),
    both!("c.nge", 0x3d, NO_FD, COMPARE),
    both!("c.le", 0x3e, NO_FD, COMPARE),
    both!("c.ngt", 0x3f, NO_FD, COMPARE),
];

/// The conversions to a single and to a double, each from the other formats, and the forms whose
/// operand the decoder's text has no place for.
const REST: &[Row] = &[
    fpu("cvt.s.d", 17, 0x20, NO_FT, TWO),
    fpu("cvt.s.w", 20, 0x20, NO_FT, TWO),
    fpu("cvt.s.l", 21, 0x20, NO_FT, TWO),
    fpu("cvt.d.s", 16, 0x21, NO_FT, TWO),
    fpu("cvt.d.w", 20, 0x21, NO_FT, TWO),
    fpu("cvt.d.l", 21, 0x21, NO_FT, TWO),
    own("cache", 0xfc00_0000, 0x2f << 26, &[CACHE_OP, RS, OFFSET]),
    own("syscall", 0xfc00_003f, 0x0c, &[CODE]),
    own("break", 0xfc00_003f, 0x0d, &[CODE]),
    own("tge", 0xfc00_003f, 0x30, TRAP),
    own("tgeu", 0xfc00_003f, 0x31, TRAP),
    own("tlt", 0xfc00_003f, 0x32, TRAP),
    own("tltu", 0xfc00_003f, 0x33, TRAP),
    own("teq", 0xfc00_003f, 0x34, TRAP),
    own("tne", 0xfc00_003f, 0x36, TRAP),
];

/// The assembler's own rows as a table, to decode a word back to the text of one.
static OWN: LazyLock<Table> = LazyLock::new(|| {
    let rows: Vec<Row> = BOTH.iter().flatten().chain(REST).copied().collect();
    Table::new(&rows).expect("the assembler's own MIPS rows make a table")
});

/// The machine whose rows the decoder `mips` reads.
fn machine(mips: Mips) -> &'static Machine {
    if mips.allegrex {
        Mips::allegrex_machine()
    } else if mips.r5900 {
        Mips::r5900_machine()
    } else if mips.vr4300 {
        Mips::vr4300_machine()
    } else if mips.r3000 {
        Mips::r3000_machine()
    } else {
        Mips::machine()
    }
}

/// Whether the assembler's own rows are rows of this processor: the VR4300 alone has the FPU they
/// describe.
fn has_own(mips: Mips) -> bool {
    mips.vr4300 && !mips.allegrex && !mips.r5900
}

/// The forms the assembler has beside the decoder's rows for the R5900 and for the Allegrex.
fn forms(mips: Mips) -> &'static [Spec] {
    if mips.allegrex {
        mips_allegrex::specs()
    } else if mips.r5900 {
        mips_r5900::specs()
    } else {
        &[]
    }
}

/// Whether the field is a register of the FPU, which the decoder prints as a number.
fn is_float(field: &Field) -> bool {
    field.kind == Kind::Imm && field.width == 5 && matches!(field.name, "fs" | "ft" | "fd")
}

fn bad(operand: &str) -> Error {
    Error::Operands(operand.to_owned())
}

/// The number of a general register: the decoder's name for it, `$` and its number, or its name in
/// the calling convention.
pub(crate) fn register(machine: &Machine, text: &str) -> Option<i64> {
    let at = machine
        .registers
        .iter()
        .position(|register| register.name == text)
        .or_else(|| ALIASES.iter().position(|&alias| alias == text))
        .or_else(|| {
            let digits = text.strip_prefix('$')?;
            digits.parse::<usize>().ok().filter(|&n| n < 32 && digits.bytes().all(|b| b.is_ascii_digit()))
        })
        .or_else(|| (text == "$s8").then_some(30))?;
    i64::try_from(at).ok()
}

/// `$f<n>`, or the number the decoder prints.
pub(crate) fn float(text: &str) -> Option<i64> {
    match text.strip_prefix("$f") {
        Some(digits) => digits.parse::<i64>().ok().filter(|n| (0..32).contains(n) && digits.bytes().all(|b| b.is_ascii_digit())),
        None => text::number(text),
    }
}

/// `%hi(...)` or `%lo(...)`: the half and what it is a half of.
pub(crate) fn half(text: &str) -> Option<(RelocKind, Expr)> {
    let (kind, rest) = if let Some(rest) = text.strip_prefix("%hi") {
        (RelocKind::MipsHi16, rest)
    } else {
        (RelocKind::MipsLo16, text.strip_prefix("%lo")?)
    };
    let inner = rest.trim().strip_prefix('(')?.strip_suffix(')')?;
    Some((kind, text::expr(inner)?))
}

/// A part of the word an operand fills after the fields have made it: what a relocation would.
type Late = Option<(RelocKind, Expr)>;

/// The value of `field` from its operand, or zero and what fills the field later.
fn value(machine: &Machine, field: &Field, operand: &str, address: u64, late: &mut Late) -> Result<i64, Error> {
    let later = |late: &mut Late, kind: RelocKind, expr: Expr| {
        if late.replace((kind, expr)).is_some() { Err(bad(operand)) } else { Ok(0) }
    };
    match field.kind {
        Kind::Reg => register(machine, operand).ok_or_else(|| bad(operand)),
        Kind::Imm if field.name == "index" && field.width == 26 => {
            later(late, RelocKind::MipsJump26, text::expr(operand).ok_or_else(|| bad(operand))?)
        }
        Kind::Imm if is_float(field) => float(operand).ok_or_else(|| bad(operand)),
        Kind::Imm | Kind::Mem { .. } => match half(operand) {
            Some((kind, expr)) if field.lo == 0 && field.width == 16 => later(late, kind, expr),
            Some(_) => Err(bad(operand)),
            None => text::number(operand).ok_or_else(|| bad(operand)),
        },
        Kind::Rel { shift, from } => match text::expr(operand).ok_or_else(|| bad(operand))? {
            Expr::Num(target) => {
                let origin = address.wrapping_add_signed(i64::from(from));
                let mask = if machine.address_bits >= 64 { u64::MAX } else { (1u64 << machine.address_bits) - 1 };
                let distance = (target as u64).wrapping_sub(origin) & mask;
                // The distance as a signed number of the address's width.
                let sign = 1u64 << (machine.address_bits.min(64) - 1);
                let distance = (distance ^ sign).wrapping_sub(sign) as i64;
                if distance & ((1i64 << shift) - 1) != 0 {
                    return Err(Error::Range(format!("{target:#x} is not on an instruction's boundary")));
                }
                Ok(distance >> shift)
            }
            expr @ Expr::Sym { .. } if (field.lo, field.width, shift, from) == (0, 16, 2, 4) => later(late, RelocKind::MipsBranch16, expr),
            Expr::Sym { name, .. } => Err(Error::Symbol(name)),
        },
    }
}

/// The word of `row` from the operands of a line.
fn encode_row(machine: &Machine, row: &Row, operands: &[&str], address: u64) -> Result<(u32, Option<Fixup>), Error> {
    let is_base = |field: &Field| row.fields.iter().any(|other| matches!(other.kind, Kind::Mem { base, .. } if base == field.name));
    let shown: Vec<usize> = (0..row.fields.len()).filter(|&at| !(row.fields[at].kind == Kind::Reg && is_base(&row.fields[at]))).collect();
    if shown.len() != operands.len() {
        return Err(Error::Operands(format!("`{}` takes {} operands", row.name, shown.len())));
    }
    let mut values = vec![0i64; row.fields.len()];
    let mut late = None;
    for (&at, &operand) in shown.iter().zip(operands) {
        let field = &row.fields[at];
        let mut operand = operand;
        if let Kind::Mem { base, .. } = field.kind {
            // `disp(base)`, or `(base)` for no displacement.
            let (disp, rest) = operand.rsplit_once('(').ok_or_else(|| bad(operand))?;
            let register = register(machine, rest.strip_suffix(')').ok_or_else(|| bad(operand))?.trim()).ok_or_else(|| bad(operand))?;
            let base = row.fields.iter().position(|other| other.name == base && other.kind == Kind::Reg).ok_or_else(|| bad(operand))?;
            values[base] = register;
            operand = disp.trim();
            if operand.is_empty() {
                continue;
            }
        }
        values[at] = value(machine, field, operand, address, &mut late)?;
    }
    let word = ra_asm_machine::assemble(row, &values).map_err(|error| Error::Range(error.to_string()))?;
    match late {
        Some((kind, expr)) => kind.place(word, address, expr),
        None => Ok((word, None)),
    }
}

/// The word of one line at `address`, and the symbol it names when it names one.
pub(crate) fn encode(mips: Mips, line: &str, address: u64) -> Result<(u32, Option<Fixup>), Error> {
    let (name, rest) = text::mnemonic(line);
    let operands = text::operands(rest);
    let machine = machine(mips);
    let own = if has_own(mips) { OWN.rows() } else { &[] };
    let mut failure: Option<Error> = None;
    for row in machine.table.rows().iter().chain(own).filter(|row| row.name == name) {
        match encode_row(machine, row, &operands, address) {
            Ok(done) => return Ok(done),
            // What a form of the right shape refused says more than a form of another shape does.
            Err(error) => {
                if failure.is_none() || !matches!(error, Error::Operands(_)) {
                    failure = Some(error);
                }
            }
        }
    }
    // The processor's other forms; what a row refused for more than its shape stays the answer.
    if failure.as_ref().is_none_or(|error| matches!(error, Error::Operands(_))) {
        match mips_ext::encode(forms(mips), machine, line, address) {
            Some(Ok(done)) => return Ok(done),
            Some(Err(error)) => failure = Some(error),
            None => {}
        }
    }
    Err(failure.unwrap_or_else(|| Error::Mnemonic(name.to_owned())))
}

pub(crate) fn hex(value: i64) -> String {
    if value < 0 { format!("-{:#x}", value.unsigned_abs()) } else { format!("{value:#x}") }
}

/// The text of `word` in the assembler's own rows, which name the bits the decoder's text leaves
/// out: `add.s $f0, $f2, $f4`, `cache 0x14, 0x0($4)`, `syscall 0x1`, `teq $3, $zero, 0x7`. `None` when the word is
/// none of them or the processor has no such rows. Assembling the text gives the word back.
///
/// On the R5900 and the Allegrex the text is by the forms of `mips_r5900` and `mips_allegrex`:
/// `vadd.xyz $vf1, $vf2, $vf3`, `pmfhl.lw $2`, `vadd.q C000, C010, C020`, `lv.q C000, 0x10($4)`.
/// A branch of theirs has no text here, since its target needs the word's address.
pub fn own_text(mips: Mips, word: u32) -> Option<String> {
    if mips.allegrex || mips.r5900 {
        return mips_ext::text(forms(mips), machine(mips), word);
    }
    if !has_own(mips) {
        return None;
    }
    let decoded = OWN.decode(word)?;
    let registers = machine(mips).registers;
    let general = |name: &str| Some(registers.get(usize::try_from(decoded.field(name)?).ok()?)?.name);
    let mut operands = Vec::new();
    for (field, &value) in decoded.row.fields.iter().zip(&decoded.values) {
        match field.kind {
            Kind::Mem { base, .. } => operands.push(format!("{}({})", hex(value), general(base)?)),
            Kind::Reg if decoded.row.fields.iter().any(|other| matches!(other.kind, Kind::Mem { base, .. } if base == field.name)) => {}
            Kind::Reg => operands.push(general(field.name)?.to_owned()),
            Kind::Imm if is_float(field) => operands.push(format!("$f{value}")),
            Kind::Imm | Kind::Rel { .. } => operands.push(hex(value)),
        }
    }
    Some(if operands.is_empty() { decoded.row.name.to_owned() } else { format!("{}\t{}", decoded.row.name, operands.join(", ")) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const N64: Mips = Mips { big_endian: true, r5900: false, allegrex: false, vr4300: true, r3000: false };

    fn word(line: &str, address: u64) -> Result<u32, Error> {
        encode(N64, line, address).map(|(word, _)| word)
    }

    #[test]
    fn the_plain_forms() {
        assert_eq!(word("nop", 0), Ok(0));
        assert_eq!(word("addiu\t$sp, $sp, -0x18", 0), Ok(0x27bd_ffe8));
        assert_eq!(word("sw\t$ra, 0x14($sp)", 0), Ok(0xafbf_0014));
        assert_eq!(word("lw $4, ($5)", 0), Ok(0x8ca4_0000));
        assert_eq!(word("jr\t$ra", 0), Ok(0x03e0_0008));
        assert_eq!(word("lui\t$2, 0x8000", 0), Ok(0x3c02_8000));
        assert_eq!(word("dsll32\t$2, $3, 0x1f", 0), Ok(0x0003_17fc));
    }

    #[test]
    fn a_register_has_three_names() {
        let by_number = word("addu $2, $4, $31", 0);
        assert_eq!(by_number, Ok(0x009f_1021));
        assert_eq!(word("addu $v0, $a0, $ra", 0), by_number);
        assert_eq!(word("addu $2, $a0, $ra", 0), by_number);
        assert_eq!(word("move $fp, $sp", 0), word("move $30, $29", 0));
        assert!(word("addu $2, $4, $32", 0).is_err());
    }

    #[test]
    fn targets_are_addresses() {
        assert_eq!(word("bnez\t$2, 0x80000410", 0x8000_0400), Ok(0x1440_0003));
        assert_eq!(word("b\t0x80000400", 0x8000_0400), Ok(0x1000_ffff));
        assert_eq!(word("jal\t0x80001000", 0x8000_0400), Ok(0x0c00_0400));
        assert!(matches!(word("bnez $2, 0x80000412", 0x8000_0400), Err(Error::Range(_))));
        assert!(matches!(word("bnez $2, 0x80100000", 0x8000_0400), Err(Error::Range(_))));
        assert!(matches!(word("j 0x90000000", 0x8000_0400), Err(Error::Range(_))));
    }

    #[test]
    fn halves_of_a_number() {
        assert_eq!(word("lui $2, %hi(0x80018000)", 0), Ok(0x3c02_8002));
        assert_eq!(word("addiu $2, $2, %lo(0x80018000)", 0), Ok(0x2442_8000));
        assert_eq!(word("lw $3, %lo(0x80018004)($2)", 0), Ok(0x8c43_8004));
    }

    #[test]
    fn a_symbol_is_left_for_later() {
        let (word, fixup) = encode(N64, "jal main+8", 0).unwrap();
        assert_eq!(word, 0x0c00_0000);
        assert_eq!(fixup, Some(Fixup { kind: RelocKind::MipsJump26, symbol: "main".to_owned(), addend: 8 }));
        let (_, fixup) = encode(N64, "beq $2, $3, loop", 0).unwrap();
        assert_eq!(fixup.map(|fixup| fixup.kind), Some(RelocKind::MipsBranch16));
        let (_, fixup) = encode(N64, "lui $2, %hi(table)", 0).unwrap();
        assert_eq!(fixup.map(|fixup| fixup.kind), Some(RelocKind::MipsHi16));
    }

    #[test]
    fn what_is_wrong_is_refused() {
        assert_eq!(word("frobnicate $2", 0), Err(Error::Mnemonic("frobnicate".to_owned())));
        assert!(matches!(word("addu $2, $3", 0), Err(Error::Operands(_))));
        assert!(matches!(word("addiu $2, $3, 0x8000", 0), Err(Error::Range(_))));
        assert!(matches!(word("sll $2, $3, 32", 0), Err(Error::Range(_))));
    }

    /// Every row of every processor: a word of the row, with each field at a value of its own,
    /// is decoded, and its text assembles back to it.
    #[test]
    fn every_row_of_every_processor() {
        let base = Mips { big_endian: true, ..Mips::default() };
        let processors = [
            base,
            Mips { r5900: true, ..base },
            Mips { allegrex: true, ..base },
            Mips { vr4300: true, ..base },
            Mips { r3000: true, ..base },
        ];
        let address = 0x8000_0400;
        for mips in processors {
            for row in machine(mips).table.rows() {
                let values: Vec<i64> = (0..row.fields.len()).map(|at| 3 + 2 * at as i64).collect();
                let Ok(word) = ra_asm_machine::assemble(row, &values) else { continue };
                let text = ra_asm_arch::Arch::decode(&mips, &word.to_be_bytes(), address).unwrap().text;
                assert_eq!(encode(mips, &text, address), Ok((word, None)), "{text} of {}", machine(mips).name);
            }
        }
    }

    #[test]
    fn the_own_rows_name_every_bit() {
        assert_eq!(word("add.s $f0, $f12, $f14", 0), Ok(0x460e_6000));
        assert_eq!(word("cvt.d.w $f2, $f4", 0), Ok(0x4680_20a1));
        assert_eq!(word("c.lt.d $f12, $f14", 0), Ok(0x462e_603c));
        assert_eq!(word("cache 0x14, 0x10($4)", 0), Ok(0xbc94_0010));
        assert_eq!(word("syscall 0x1", 0), Ok(0x0000_004c));
        assert_eq!(word("teq $3, $zero, 0x7", 0), Ok(0x0060_01f4));
        assert_eq!(word("mfc1 $2, $f12", 0), word("mfc1 $2, 0xc", 0));
        for row in OWN.rows() {
            // Every field at a value of its own, so a field read from the wrong place shows.
            let values: Vec<i64> = (0..row.fields.len()).map(|at| 3 + 2 * at as i64).collect();
            let word = ra_asm_machine::assemble(row, &values).unwrap();
            let text = own_text(N64, word).unwrap();
            assert_eq!(encode(N64, &text, 0), Ok((word, None)), "{text}");
        }
    }
}
