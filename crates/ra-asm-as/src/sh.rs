//! The SH-4: the rows of `ra-asm-sh` read the other way. A line is matched to the rows of its
//! mnemonic by the shape of each operand, and the operands fill the fields the decoder printed
//! them from.
//!
//! The decoder needs the FPU's mode to read a word; the assembler does not, since the text says
//! it: `fr2` is a single, `dr2` a double and `xd2` a pair of the back bank.

use ra_asm_sh::decode::{Arg, rows};
use ra_asm_sh::registers::{self, REGISTERS};

use crate::Error;
use crate::reloc::{Fixup, RelocKind};
use crate::text;

/// The number after `prefix`, below `count`: `r12` of `r`, `fr3` of `fr`.
fn numbered(text: &str, prefix: &str, count: u16) -> Option<u16> {
    let digits = text.strip_prefix(prefix)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || (digits.len() > 1 && digits.starts_with('0')) {
        return None;
    }
    digits.parse::<u16>().ok().filter(|&n| n < count)
}

fn general(text: &str) -> Option<u16> {
    numbered(text, "r", 16)
}

/// `dr<n>`, `fv<n>`: a register that stands for `step` singles, named by the first.
fn wide(text: &str, prefix: &str, step: u16) -> Option<u16> {
    numbered(text, prefix, 16).filter(|n| n % step == 0)
}

/// The two parts of `@(a,b)`.
fn pair(text: &str) -> Option<(&str, &str)> {
    let (first, second) = text.strip_prefix("@(")?.strip_suffix(')')?.split_once(',')?;
    Some((first.trim(), second.trim()))
}

/// What a bare operand names when it is an address: a number or a symbol, and no register.
fn address_of(operand: &str) -> Option<text::Expr> {
    if REGISTERS.iter().any(|register| register.name == operand) {
        return None;
    }
    text::expr(operand)
}

/// A number that must be a multiple of `scale` and, divided by it, below `count`.
fn scaled(operand: &str, scale: u8, count: i64) -> Option<Result<u16, Error>> {
    let value = text::number(operand)?;
    let scale = i64::from(scale);
    Some(if value % scale == 0 && (0..count).contains(&(value / scale)) {
        Ok((value / scale) as u16)
    } else {
        Err(Error::Range(format!("the displacement {value} does not fit")))
    })
}

/// One operand against the argument of a row: `None` when the operand is not of the argument's
/// shape, else the bits it sets in the word, or why its value does not fit.
fn arg(arg: Arg, operand: &str, address: u64, fixup: &mut Option<Fixup>) -> Option<Result<u16, Error>> {
    let n = |register: u16| Some(Ok(register << 8));
    let m = |register: u16| Some(Ok(register << 4));
    let mut target = |kind: RelocKind| {
        let expr = address_of(operand)?;
        Some(kind.place(0, address, expr).map(|(bits, symbol)| {
            *fixup = symbol;
            bits as u16
        }))
    };
    match arg {
        Arg::N => n(general(operand)?),
        Arg::M => m(general(operand)?),
        Arg::R0 => (operand == "r0").then_some(Ok(0)),
        Arg::Bank => m(numbered(operand.strip_suffix("_bank")?, "r", 8)?),
        Arg::Reg(id) => (registers::register(id).name == operand).then_some(Ok(0)),
        Arg::Via | Arg::AtN => n(general(operand.strip_prefix('@')?)?),
        Arg::AtM => m(general(operand.strip_prefix('@')?)?),
        Arg::PostN => n(general(operand.strip_prefix('@')?.strip_suffix('+')?)?),
        Arg::PostM => m(general(operand.strip_prefix('@')?.strip_suffix('+')?)?),
        Arg::PreN => n(general(operand.strip_prefix("@-")?)?),
        Arg::IdxN | Arg::IdxM => {
            let (index, base) = pair(operand)?;
            let base = general(base)?;
            (index == "r0").then_some(Ok(if arg == Arg::IdxN { base << 8 } else { base << 4 }))
        }
        Arg::DispN(scale) | Arg::DispM(scale) => {
            let (disp, base) = pair(operand)?;
            let base = general(base)?;
            let shift = if matches!(arg, Arg::DispN(_)) { 8 } else { 4 };
            Some(scaled(disp, scale, 16)?.map(|disp| disp | (base << shift)))
        }
        Arg::Gbr(scale) => {
            let (disp, base) = pair(operand)?;
            if base != "gbr" {
                return None;
            }
            scaled(disp, scale, 256)
        }
        Arg::IdxGbr => (pair(operand)? == ("r0", "gbr")).then_some(Ok(0)),
        Arg::PcWord => target(RelocKind::ShWord8),
        Arg::PcLong => target(RelocKind::ShLong8),
        Arg::Near => target(RelocKind::ShBranch8),
        Arg::Far => target(RelocKind::ShBranch12),
        Arg::Simm | Arg::Uimm => {
            let value = text::number(operand.strip_prefix('#')?)?;
            let range = if arg == Arg::Simm { -128..128 } else { 0..256 };
            Some(if range.contains(&value) { Ok(value as u16 & 0xff) } else { Err(Error::Range(format!("#{value} does not fit a byte"))) })
        }
        Arg::FrN => n(numbered(operand, "fr", 16)?),
        Arg::FrM => m(numbered(operand, "fr", 16)?),
        Arg::DrN => n(wide(operand, "dr", 2)?),
        Arg::DrM => m(wide(operand, "dr", 2)?),
        Arg::FvN => Some(Ok(wide(operand, "fv", 4)? << 8)),
        Arg::FvM => Some(Ok(wide(operand, "fv", 4)? << 6)),
        Arg::PairN | Arg::PairM => {
            // `xd<n>` is the pair of the back bank: the field's low bit set.
            let field = wide(operand, "dr", 2).or_else(|| Some(wide(operand, "xd", 2)? + 1))?;
            if arg == Arg::PairN { n(field) } else { m(field) }
        }
    }
}

/// The word of one line at `address`, and the symbol it names when it names one.
pub(crate) fn encode(line: &str, address: u64) -> Result<(u16, Option<Fixup>), Error> {
    let (name, rest) = text::mnemonic(line);
    let operands = text::operands(rest);
    let mut failure: Option<Error> = None;
    let mut named = false;
    'rows: for row in rows().iter().filter(|row| row.name == name) {
        named = true;
        if row.args.len() != operands.len() {
            continue;
        }
        let mut word = row.bits;
        let mut fixup = None;
        for (&wanted, &operand) in row.args.iter().zip(&operands) {
            match arg(wanted, operand, address, &mut fixup) {
                None => continue 'rows,
                Some(Err(error)) => {
                    failure = Some(error);
                    continue 'rows;
                }
                Some(Ok(bits)) => word |= bits,
            }
        }
        // An operand over the row's fixed bits is no operand of this row.
        if word & row.mask == row.bits {
            return Ok((word, fixup));
        }
    }
    Err(failure.unwrap_or_else(|| if named { Error::Operands(rest.to_owned()) } else { Error::Mnemonic(name.to_owned()) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(line: &str, address: u64) -> Result<u16, Error> {
        encode(line, address).map(|(word, _)| word)
    }

    #[test]
    fn the_plain_forms() {
        assert_eq!(word("nop", 0), Ok(0x0009));
        assert_eq!(word("rts", 0), Ok(0x000b));
        assert_eq!(word("mov\tr1,r2", 0), Ok(0x6213));
        assert_eq!(word("mov\t#-1,r3", 0), Ok(0xe3ff));
        assert_eq!(word("add\t#4,r15", 0), Ok(0x7f04));
        assert_eq!(word("add\tr4,r5", 0), Ok(0x354c));
        assert_eq!(word("sts.l\tpr,@-r15", 0), Ok(0x4f22));
        assert_eq!(word("lds.l\t@r15+,pr", 0), Ok(0x4f26));
        assert_eq!(word("jsr\t@r3", 0), Ok(0x430b));
        assert_eq!(word("stc\tr2_bank,r1", 0), Ok(0x01a2));
        assert_eq!(word("cmp/eq\t#5,r0", 0), Ok(0x8805));
    }

    #[test]
    fn memory_operands() {
        assert_eq!(word("mov.l\tr1,@(8,r2)", 0), Ok(0x1212));
        assert_eq!(word("mov.l\t@(8,r2),r1", 0), Ok(0x5122));
        assert_eq!(word("mov.b\tr0,@(3,r4)", 0), Ok(0x8043));
        assert_eq!(word("mov.w\t@(6,r4),r0", 0), Ok(0x8543));
        assert_eq!(word("mov.l\t@(r0,r2),r1", 0), Ok(0x012e));
        assert_eq!(word("mov.l\tr0,@(16,gbr)", 0), Ok(0xc204));
        assert_eq!(word("or.b\t#1,@(r0,gbr)", 0), Ok(0xcf01));
        assert!(matches!(word("mov.l r1,@(6,r2)", 0), Err(Error::Range(_))));
        assert!(matches!(word("mov.l r1,@(64,r2)", 0), Err(Error::Range(_))));
    }

    #[test]
    fn targets_are_addresses() {
        assert_eq!(word("bra\t0x8c010010", 0x8c01_0010), Ok(0xaffe));
        assert_eq!(word("bt\t0x8c010018", 0x8c01_0010), Ok(0x8902));
        assert_eq!(word("mov.l\t0x8c01001c,r1", 0x8c01_0012), Ok(0xd102));
        assert_eq!(word("mov.w\t0x8c01001c,r1", 0x8c01_0012), Ok(0x9103));
        assert_eq!(word("mova\t0x8c01001c,r0", 0x8c01_0012), Ok(0xc702));
        assert!(matches!(word("bt 0x8c010400", 0x8c01_0010), Err(Error::Range(_))));
        assert!(matches!(word("mov.l 0x8c010000,r1", 0x8c01_0012), Err(Error::Range(_))));
    }

    #[test]
    fn the_text_says_the_mode() {
        assert_eq!(word("fadd\tfr1,fr2", 0), Ok(0xf210));
        assert_eq!(word("fadd\tdr2,dr4", 0), Ok(0xf420));
        assert_eq!(word("fmov\tdr2,xd4", 0), Ok(0xf52c));
        assert_eq!(word("fmov\t@r1,fr2", 0), Ok(0xf218));
        assert_eq!(word("fipr\tfv4,fv8", 0), Ok(0xf9ed));
        assert_eq!(word("ftrv\txmtrx,fv12", 0), Ok(0xfdfd));
        assert_eq!(word("fmac\tfr0,fr1,fr2", 0), Ok(0xf21e));
        assert!(matches!(word("fadd dr1,dr2", 0), Err(Error::Operands(_))));
    }

    #[test]
    fn a_symbol_is_left_for_later() {
        assert_eq!(encode("bsr main", 0), Ok((0xb000, Some(Fixup { kind: RelocKind::ShBranch12, symbol: "main".to_owned(), addend: 0 }))));
        assert_eq!(encode("mov.l pool+4,r1", 0).map(|(word, fixup)| (word, fixup.map(|f| f.kind))), Ok((0xd100, Some(RelocKind::ShLong8))));
        assert_eq!(word("frobnicate r1", 0), Err(Error::Mnemonic("frobnicate".to_owned())));
        assert!(matches!(word("mov r1", 0), Err(Error::Operands(_))));
    }
}
