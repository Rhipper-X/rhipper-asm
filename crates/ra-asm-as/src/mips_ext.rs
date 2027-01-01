//! The forms of a MIPS processor that the rows of `ra-asm-mips` do not spell out: a [`Spec`] is a
//! mnemonic, the bits it fixes and the operands that fill the rest, each operand an [`Arg`] that
//! reads its text into its bits and writes its bits back as text. The R5900's are in
//! `mips_r5900`, the Allegrex's in `mips_allegrex`.
//!
//! Every bit of a form's word is either fixed or an operand's, so the text of a word names all of
//! it and assembles back to it.

use ra_asm_machine::Machine;

use crate::Error;
use crate::mips;
use crate::reloc::{Fixup, RelocKind};
use crate::text::{self, Expr};

/// The lanes of a vector of the R5900's vector unit, `x` first.
const LANES: [&str; 4] = ["x", "y", "z", "w"];

/// The `dest` mask of a vector unit's instruction: `x` in bit 24, `w` in bit 21.
const DEST: u32 = 0x01e0_0000;

/// How a load or store of the vector unit steps the integer register it goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// `($vi1)`: the register as it is.
    Plain,
    /// `($vi1++)`: the register, which then steps up.
    Increment,
    /// `(--$vi1)`: the register less one, which it keeps.
    Decrement,
}

/// The conditions a form of `vcmp` takes, by the registers they compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compares {
    /// `FL` and `TR`, which read nothing.
    Nothing,
    /// `EZ` to `NS`, the tests of one register.
    One,
    /// `EQ` to `GT`, of two.
    Two,
}

/// The conditions of `vcmp` by their number.
const CONDITIONS: [&str; 16] = ["FL", "EQ", "LT", "LE", "TR", "NE", "GE", "GT", "EZ", "EN", "EI", "ES", "NZ", "NN", "NI", "NS"];

/// The constants a source prefix gives a lane: by the two bits that otherwise select a lane, and
/// the four more the lane's magnitude bit selects.
const PREFIX_CONSTANTS: [&str; 8] = ["0", "1", "2", "1/2", "3", "1/3", "1/4", "1/6"];

/// The constants of `vcst` by their index, from 1.
const CONSTANTS: [&str; 19] = [
    "VFPU_HUGE",
    "VFPU_SQRT2",
    "VFPU_SQRT1_2",
    "VFPU_2_SQRTPI",
    "VFPU_2_PI",
    "VFPU_1_PI",
    "VFPU_PI_4",
    "VFPU_PI_2",
    "VFPU_PI",
    "VFPU_E",
    "VFPU_LOG2E",
    "VFPU_LOG10E",
    "VFPU_LN2",
    "VFPU_LN10",
    "VFPU_2PI",
    "VFPU_PI_6",
    "VFPU_LOG10TWO",
    "VFPU_LOG2TEN",
    "VFPU_SQRT3_2",
];

/// The VFPU's control registers by their number less 128.
const CONTROLS: [&str; 16] = [
    "VFPU_PFXS",
    "VFPU_PFXT",
    "VFPU_PFXD",
    "VFPU_CC",
    "VFPU_INF4",
    "VFPU_RSV5",
    "VFPU_RSV6",
    "VFPU_REV",
    "VFPU_RCX0",
    "VFPU_RCX1",
    "VFPU_RCX2",
    "VFPU_RCX3",
    "VFPU_RCX4",
    "VFPU_RCX5",
    "VFPU_RCX6",
    "VFPU_RCX7",
];

/// An operand of a form: where its bits are and how its text reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arg {
    /// A general register, five bits at the given bit.
    Gpr(u8),
    /// A register of the FPU, `$f12`.
    Fpr(u8),
    /// A number.
    Imm { lo: u8, width: u8, signed: bool },
    /// A number that is a multiple of two to the `shift`, held without its low bits: the address
    /// `vcallms` calls, in bytes.
    Scaled { lo: u8, width: u8, shift: u8 },
    /// `offset(base)`: the base in bits 21 to 25 and a signed 16-bit offset whose `low` low bits
    /// are zero in the text, since another operand has them in the word.
    Mem { low: u8 },
    /// The address a branch goes to, in its low 16 bits.
    Target,
    /// A word the text has and the word has no bits for: `$ACC`, `wb`. A `$` and the case of the
    /// letters do not matter.
    Lit(&'static str),
    /// A vector register of the R5900's vector unit, `$vf12`.
    Vf(u8),
    /// A vector register and one lane of it, `$vf12x`: the register, and where the lane's two bits are.
    VfLane { lo: u8, lane: u8 },
    /// A vector register with the lanes the form fixes, which the text may leave out: `$vf12w`.
    VfLanes { lo: u8, lanes: &'static str },
    /// An integer register of the vector unit, `$vi12`: sixteen of them.
    Vi(u8),
    /// A control register of the vector unit, by the number `cfc2` and `ctc2` give it: `$vi0` to `$vi31`.
    Vc(u8),
    /// The integer register a load or store of the vector unit goes through.
    ViAt { lo: u8, step: Step },
    /// A VFPU vector of `n` lanes, seven bits: `S000` for one lane, `C000` or `R000` for more.
    Vec { lo: u8, n: u8 },
    /// A VFPU matrix of `n` rows, `M000` or `E000`; `flip` for the operand whose transpose bit
    /// the word holds inverted.
    Mat { lo: u8, n: u8, flip: bool },
    /// The VFPU vector of a load or store: five bits at 16 and the rest in the low bits of the
    /// offset, two of a single and one of a quad.
    Split { n: u8 },
    /// The condition of `vcmp`, in the low four bits.
    Cond(Compares),
    /// The lanes of `vpfxs` and `vpfxt`: `[x,-y,|z|,1/2]`.
    Source,
    /// The lanes of `vpfxd`: `[0:1,-1:1,m,_]`.
    Sink,
    /// The lanes of `vrot`: `[c,s,0]`.
    Rot { n: u8 },
    /// The constant of `vcst`: its name or its index.
    Const,
    /// The 16 bits of a half-precision float: a number for the bits, or a float with a point in it.
    Half,
    /// A control register of the VFPU, seven bits: its name, or its number from 128.
    Ctl { lo: u8 },
}

/// What an operand gives the word.
enum Piece {
    Bits(u32),
    /// A part of the word filled after the rest, as a relocation would, and the operand's other bits.
    Late(RelocKind, Expr, u32),
}

fn bad(operand: &str) -> Error {
    Error::Operands(operand.to_owned())
}

/// The bits of a field `width` wide at `lo`.
const fn field(lo: u8, width: u8) -> u32 {
    (((1u64 << width) - 1) as u32) << lo
}

fn get(word: u32, lo: u8, width: u8) -> u32 {
    (word >> lo) & field(0, width)
}

/// `value` in the field, refused when it does not fit.
fn put(lo: u8, width: u8, signed: bool, value: i64) -> Result<u32, Error> {
    let range = if signed { -(1i64 << (width - 1))..(1i64 << (width - 1)) } else { 0..(1i64 << width) };
    if !range.contains(&value) {
        return Err(Error::Range(format!("{value} does not fit {width} bits")));
    }
    Ok(((value as u32) & field(0, width)) << lo)
}

fn signed(raw: u32, width: u8) -> i64 {
    let shift = 32 - u32::from(width);
    i64::from(((raw << shift) as i32) >> shift)
}

/// `$vf12` or `vf12` for the prefix `vf` and fewer than `count` registers: the number, and what
/// follows it.
fn numbered<'a>(text: &'a str, prefix: &str, count: u32) -> Option<(u32, &'a str)> {
    let text = text.strip_prefix('$').unwrap_or(text);
    if !text.get(..prefix.len())?.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = &text[prefix.len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 2 {
        return None;
    }
    let n: u32 = rest[..digits].parse().ok()?;
    (n < count).then_some((n, &rest[digits..]))
}

/// A register with nothing after its number.
fn whole(text: &str, prefix: &str, count: u32) -> Option<u32> {
    numbered(text, prefix, count).filter(|(_, rest)| rest.is_empty()).map(|(n, _)| n)
}

fn lane(text: &str) -> Option<u32> {
    (0u32..).zip(LANES).find(|(_, lane)| lane.eq_ignore_ascii_case(text)).map(|(at, _)| at)
}

/// The lanes of a `dest` mask, a part of `xyzw` in that order, as the mask's bits.
fn dest(lanes: &str) -> Option<u32> {
    let mut rest = lanes;
    let mut mask = 0;
    for (bit, lane) in [8, 4, 2, 1].into_iter().zip(LANES) {
        if let Some(after) = rest.strip_prefix(lane) {
            mask |= bit;
            rest = after;
        }
    }
    rest.is_empty().then_some(mask << 21)
}

fn dest_text(word: u32) -> String {
    [8, 4, 2, 1].into_iter().zip(LANES).filter(|(bit, _)| (word >> 21) & bit != 0).map(|(_, lane)| lane).collect()
}

/// The letter and the three digits of a VFPU register's name: the matrix, then two of column and row.
fn vfpu_name(text: &str) -> Option<(char, u32, u32, u32)> {
    let &[letter, m, a, b] = text.as_bytes() else { return None };
    let digit = |c: u8, count: u8| c.checked_sub(b'0').filter(|&d| d < count).map(u32::from);
    Some((char::from(letter.to_ascii_uppercase()), digit(m, 8)?, digit(a, 4)?, digit(b, 4)?))
}

/// The bits of the first row of a vector or a matrix longer than one: a triple starts at row 0 or
/// 1, a pair and a quad at 0 or 2.
fn row_bits(row: u32, n: u8) -> Option<u32> {
    if n == 3 { (row < 2).then_some(row << 6) } else { (row & 1 == 0).then_some(row << 5) }
}

fn row_of(reg: u32, n: u8) -> u32 {
    if n == 3 { (reg >> 6) & 1 } else { (reg >> 5) & 2 }
}

/// The seven bits of a VFPU vector of `n` lanes: the single `S` matrix, column, row; the column
/// `C` matrix, column, first row; the row `R` matrix, row, first column.
fn vector(text: &str, n: u8) -> Option<u32> {
    let (letter, m, a, b) = vfpu_name(text)?;
    match (n, letter) {
        (1, 'S') => Some((m << 2) | a | (b << 5)),
        (2..=4, 'C') => Some((m << 2) | a | row_bits(b, n)?),
        (2..=4, 'R') => Some((m << 2) | b | 0x20 | row_bits(a, n)?),
        _ => None,
    }
}

fn vector_name(reg: u32, n: u8) -> String {
    let (m, column) = ((reg >> 2) & 7, reg & 3);
    if n == 1 {
        format!("S{m}{column}{}", (reg >> 5) & 3)
    } else if reg & 0x20 == 0 {
        format!("C{m}{column}{}", row_of(reg, n))
    } else {
        format!("R{m}{}{column}", row_of(reg, n))
    }
}

/// The seven bits of a VFPU matrix of `n` rows: `M` matrix, first column, first row, or its
/// transpose `E` matrix, first row, first column.
fn matrix(text: &str, n: u8) -> Option<u32> {
    let (letter, m, a, b) = vfpu_name(text)?;
    match letter {
        'M' => Some((m << 2) | a | row_bits(b, n)?),
        'E' => Some((m << 2) | b | 0x20 | row_bits(a, n)?),
        _ => None,
    }
}

fn matrix_name(reg: u32, n: u8) -> String {
    let (m, column) = ((reg >> 2) & 7, reg & 3);
    if reg & 0x20 == 0 { format!("M{m}{column}{}", row_of(reg, n)) } else { format!("E{m}{}{column}", row_of(reg, n)) }
}

/// The elements between the brackets of `[a,b,c]`, each trimmed.
fn bracketed(text: &str) -> Option<Vec<&str>> {
    let inner = text.strip_prefix('[')?.strip_suffix(']')?;
    let elements: Vec<&str> = inner.split(',').map(str::trim).collect();
    (elements.len() <= 4).then_some(elements)
}

/// The 20 bits of a source prefix: for each lane the lane or constant it takes (two bits from bit
/// 0), whether its magnitude is taken (bit 8 on), whether it is a constant (bit 12 on) and whether
/// it is negated (bit 16 on). A lane the text leaves out takes itself.
fn source(text: &str) -> Option<u32> {
    let mut bits = 0xe4;
    for (at, element) in (0u32..).zip(bracketed(text)?) {
        let (negated, rest) = match element.strip_prefix('-') {
            Some(rest) => (1, rest.trim()),
            None => (0, element),
        };
        let (select, magnitude, constant) = if let Some(inner) = rest.strip_prefix('|').and_then(|rest| rest.strip_suffix('|')) {
            (lane(inner.trim())?, 1, 0)
        } else if let Some(select) = lane(rest) {
            (select, 0, 0)
        } else {
            let index = (0u32..).zip(PREFIX_CONSTANTS).find(|(_, name)| *name == rest)?.0;
            (index & 3, index >> 2, 1)
        };
        bits =
            (bits & !(3 << (2 * at))) | (select << (2 * at)) | (magnitude << (8 + at)) | (constant << (12 + at)) | (negated << (16 + at));
    }
    Some(bits)
}

fn source_text(bits: u32) -> String {
    let lanes: Vec<String> = (0..4)
        .map(|at| {
            let (select, magnitude) = ((bits >> (2 * at)) & 3, (bits >> (8 + at)) & 1);
            let sign = if (bits >> (16 + at)) & 1 == 1 { "-" } else { "" };
            if (bits >> (12 + at)) & 1 == 1 {
                format!("{sign}{}", PREFIX_CONSTANTS[(select | (magnitude << 2)) as usize])
            } else if magnitude == 1 {
                format!("{sign}|{}|", LANES[select as usize])
            } else {
                format!("{sign}{}", LANES[select as usize])
            }
        })
        .collect();
    format!("[{}]", lanes.join(","))
}

/// The 12 bits of a destination prefix: for each lane how it is clamped (two bits from bit 0: 1
/// to `0:1`, 3 to `-1:1`) and whether it is left unwritten (`m`, bit 8 on). `_` is a lane written
/// as it comes.
fn sink(text: &str) -> Option<u32> {
    let mut bits = 0;
    for (at, element) in (0u32..).zip(bracketed(text)?) {
        let (masked, rest) = match element.strip_suffix(['m', 'M']) {
            Some(rest) => (1, rest.trim()),
            None => (0, element),
        };
        let clamp = match rest {
            "" | "_" => 0,
            "0:1" => 1,
            "-1:1" => 3,
            _ => return None,
        };
        bits |= (clamp << (2 * at)) | (masked << (8 + at));
    }
    Some(bits)
}

fn sink_text(bits: u32) -> String {
    let lanes: Vec<String> = (0..4)
        .map(|at| {
            let clamp = match (bits >> (2 * at)) & 3 {
                1 => "0:1",
                3 => "-1:1",
                _ => "",
            };
            match ((bits >> (8 + at)) & 1 == 1, clamp) {
                (false, "") => "_".to_owned(),
                (false, clamp) => clamp.to_owned(),
                (true, clamp) => format!("{clamp}m"),
            }
        })
        .collect();
    format!("[{}]", lanes.join(","))
}

/// The five bits of `vrot` for `n` lanes: the lane of the cosine in bits 0 and 1, the lane of
/// the sine in bits 2 and 3 (the same lane puts the sine in every other one), and bit 4 to negate
/// the sine. The text has one `c`, and `s` (or `-s`) in one lane or in all the others.
fn rotation(text: &str, n: u8) -> Option<u32> {
    let elements = bracketed(text)?;
    if elements.len() != usize::from(n) {
        return None;
    }
    let is = |element: &str, letter: &str| element.eq_ignore_ascii_case(letter);
    let negated = elements.iter().any(|element| element.strip_prefix('-').is_some_and(|rest| is(rest.trim(), "s")));
    let sine = if negated { "-s" } else { "s" };
    let at = |want: &str| -> Vec<u32> {
        (0u32..).zip(&elements).filter(|(_, element)| is(&element.replace(' ', ""), want)).map(|(at, _)| at).collect()
    };
    let (cosines, sines) = (at("c"), at(sine));
    let zeros = at("0").len();
    let &[cosine] = &cosines[..] else { return None };
    let sine = match sines[..] {
        [one] if zeros + 2 == elements.len() => one,
        _ if zeros == 0 && sines.len() + 1 == elements.len() => cosine,
        _ => return None,
    };
    Some(cosine | (sine << 2) | (u32::from(negated) << 4))
}

fn rotation_text(bits: u32, n: u8) -> String {
    let (cosine, sine, negated) = (bits & 3, (bits >> 2) & 3, bits & 0x10 != 0);
    let lanes: Vec<&str> = (0..u32::from(n))
        .map(|at| {
            if at == cosine {
                "c"
            } else if at == sine || sine == cosine {
                if negated { "-s" } else { "s" }
            } else {
                "0"
            }
        })
        .collect();
    format!("[{}]", lanes.join(","))
}

/// The half-precision float that is exactly `value`.
fn half(value: f32) -> Option<u16> {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let (exponent, fraction) = (((bits >> 23) & 0xff) as i32 - 127, bits & 0x7f_ffff);
    if value == 0.0 {
        return Some(sign);
    }
    if value.is_infinite() {
        return Some(sign | 0x7c00);
    }
    if value.is_nan() {
        return None;
    }
    if (-14..=15).contains(&exponent) {
        return (fraction.trailing_zeros() >= 13).then(|| sign | (((exponent + 15) as u16) << 10) | (fraction >> 13) as u16);
    }
    // A subnormal half is a count of two to the -24.
    let shift = u32::try_from(-(exponent + 1)).ok().filter(|shift| (14..=23).contains(shift))?;
    let mantissa = 0x80_0000 | fraction;
    (mantissa & ((1 << shift) - 1) == 0).then(|| sign | (mantissa >> shift) as u16)
}

impl Arg {
    /// The bits of the word the operand fills.
    fn cover(self) -> u32 {
        match self {
            Arg::Gpr(lo) | Arg::Fpr(lo) | Arg::Vf(lo) | Arg::Vi(lo) | Arg::Vc(lo) | Arg::ViAt { lo, .. } | Arg::VfLanes { lo, .. } => {
                field(lo, 5)
            }
            Arg::Imm { lo, width, .. } | Arg::Scaled { lo, width, .. } => field(lo, width),
            Arg::Mem { low } => field(21, 5) | (0xffff & !field(0, low)),
            Arg::Target | Arg::Half => 0xffff,
            Arg::Lit(_) => 0,
            Arg::VfLane { lo, lane } => field(lo, 5) | field(lane, 2),
            Arg::Vec { lo, .. } | Arg::Mat { lo, .. } | Arg::Ctl { lo } => field(lo, 7),
            Arg::Split { n } => field(16, 5) | if n == 1 { 3 } else { 1 },
            Arg::Cond(_) => 0xf,
            Arg::Source => 0xf_ffff,
            Arg::Sink => 0xfff,
            Arg::Rot { .. } | Arg::Const => field(16, 5),
        }
    }

    /// The operand's bits from its text.
    fn parse(self, machine: &Machine, operand: &str) -> Result<Piece, Error> {
        let no = || bad(operand);
        let number = || text::number(operand).ok_or_else(no);
        let bits = match self {
            Arg::Gpr(lo) => put(lo, 5, false, mips::register(machine, operand).ok_or_else(no)?)?,
            Arg::Fpr(lo) => put(lo, 5, false, mips::float(operand).ok_or_else(no)?)?,
            Arg::Imm { lo, width, signed } => put(lo, width, signed, number()?)?,
            Arg::Scaled { lo, width, shift } => {
                let value = number()?;
                if value & ((1 << shift) - 1) != 0 {
                    return Err(Error::Range(format!("{value:#x} is no multiple of {}", 1 << shift)));
                }
                put(lo, width, false, value >> shift)?
            }
            Arg::Mem { low } => {
                let (disp, rest) = operand.rsplit_once('(').ok_or_else(no)?;
                let base = mips::register(machine, rest.strip_suffix(')').ok_or_else(no)?.trim()).ok_or_else(no)?;
                let base = put(21, 5, false, base)?;
                let disp = disp.trim();
                if disp.is_empty() {
                    return Ok(Piece::Bits(base));
                }
                if let Some((kind, expr)) = mips::half(disp) {
                    return if low == 0 && kind == RelocKind::MipsLo16 { Ok(Piece::Late(kind, expr, base)) } else { Err(no()) };
                }
                let value = text::number(disp).ok_or_else(no)?;
                if value & ((1 << low) - 1) != 0 {
                    return Err(Error::Range(format!("the offset {value:#x} is no multiple of {}", 1 << low)));
                }
                base | put(0, 16, true, value)?
            }
            Arg::Target => return Ok(Piece::Late(RelocKind::MipsBranch16, text::expr(operand).ok_or_else(no)?, 0)),
            Arg::Lit(literal) => {
                let bare = |text: &str| text.strip_prefix('$').map_or_else(|| text.to_owned(), str::to_owned);
                if !bare(operand).eq_ignore_ascii_case(&bare(literal)) {
                    return Err(no());
                }
                0
            }
            Arg::Vf(lo) => whole(operand, "vf", 32).ok_or_else(no)? << lo,
            Arg::VfLane { lo, lane: at } => {
                let (n, rest) = numbered(operand, "vf", 32).ok_or_else(no)?;
                (n << lo) | (lane(rest).ok_or_else(no)? << at)
            }
            Arg::VfLanes { lo, lanes } => {
                let (n, rest) = numbered(operand, "vf", 32).ok_or_else(no)?;
                if !rest.is_empty() && !rest.eq_ignore_ascii_case(lanes) {
                    return Err(no());
                }
                n << lo
            }
            Arg::Vi(lo) => whole(operand, "vi", 16).ok_or_else(no)? << lo,
            Arg::Vc(lo) => whole(operand, "vi", 32).ok_or_else(no)? << lo,
            Arg::ViAt { lo, step } => {
                let inner = operand.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')).ok_or_else(no)?.trim();
                let inner = match step {
                    Step::Plain => Some(inner),
                    Step::Increment => inner.strip_suffix("++"),
                    Step::Decrement => inner.strip_prefix("--"),
                };
                whole(inner.ok_or_else(no)?.trim(), "vi", 16).ok_or_else(no)? << lo
            }
            Arg::Vec { lo, n } => vector(operand, n).ok_or_else(no)? << lo,
            Arg::Mat { lo, n, flip } => (matrix(operand, n).ok_or_else(no)? ^ if flip { 0x20 } else { 0 }) << lo,
            Arg::Split { n } => {
                let reg = vector(operand, n).ok_or_else(no)?;
                if n != 1 && reg & 0x40 != 0 {
                    return Err(Error::Range(format!("{operand} starts at row 2, which a load or store cannot name")));
                }
                ((reg & 0x1f) << 16) | (reg >> 5)
            }
            Arg::Cond(compares) => {
                let at = (0u32..).zip(CONDITIONS).find(|(_, name)| name.eq_ignore_ascii_case(operand)).ok_or_else(no)?.0;
                if Arg::compares(at) != compares {
                    return Err(no());
                }
                at
            }
            Arg::Source => match source(operand) {
                Some(bits) => bits,
                None => put(0, 20, false, number()?)?,
            },
            Arg::Sink => match sink(operand) {
                Some(bits) => bits,
                None => put(0, 12, false, number()?)?,
            },
            Arg::Rot { n } => match rotation(operand, n) {
                Some(bits) => bits << 16,
                None => put(16, 5, false, number()?)?,
            },
            Arg::Const => match (1u32..).zip(CONSTANTS).find(|(_, name)| name.eq_ignore_ascii_case(operand)) {
                Some((at, _)) => at << 16,
                None => put(16, 5, false, number()?)?,
            },
            Arg::Half => {
                if let Some(bits) = text::number(operand) {
                    put(0, 16, false, bits)?
                } else {
                    let value: f32 = operand.parse().map_err(|_| no())?;
                    u32::from(half(value).ok_or_else(|| Error::Range(format!("{operand} is no half-precision float")))?)
                }
            }
            Arg::Ctl { lo } => match (0u32..).zip(CONTROLS).find(|(_, name)| name.eq_ignore_ascii_case(operand)) {
                Some((at, _)) => at << lo,
                None => put(lo, 7, false, number()? - 128)?,
            },
        };
        Ok(Piece::Bits(bits))
    }

    /// The registers the condition numbered `at` compares.
    fn compares(at: u32) -> Compares {
        match at {
            0 | 4 => Compares::Nothing,
            8.. => Compares::One,
            _ => Compares::Two,
        }
    }

    /// The operand's text from the word; `None` when its bits are none the text can say.
    fn print(self, machine: &Machine, word: u32) -> Option<String> {
        let general = |lo: u8| Some(machine.registers.get(get(word, lo, 5) as usize)?.name);
        Some(match self {
            Arg::Gpr(lo) => general(lo)?.to_owned(),
            Arg::Fpr(lo) => format!("$f{}", get(word, lo, 5)),
            Arg::Imm { lo, width, signed: true } => mips::hex(signed(get(word, lo, width), width)),
            Arg::Imm { lo, width, signed: false } => mips::hex(i64::from(get(word, lo, width))),
            Arg::Scaled { lo, width, shift } => mips::hex(i64::from(get(word, lo, width)) << shift),
            Arg::Mem { low } => format!("{}({})", mips::hex(signed(word & 0xffff & !field(0, low), 16)), general(21)?),
            Arg::Target => return None,
            Arg::Lit(literal) => literal.to_owned(),
            Arg::Vf(lo) => format!("$vf{}", get(word, lo, 5)),
            Arg::VfLane { lo, lane } => format!("$vf{}{}", get(word, lo, 5), LANES[get(word, lane, 2) as usize]),
            Arg::VfLanes { lo, lanes } => format!("$vf{}{lanes}", get(word, lo, 5)),
            Arg::Vi(lo) => format!("$vi{}", Some(get(word, lo, 5)).filter(|&n| n < 16)?),
            Arg::Vc(lo) => format!("$vi{}", get(word, lo, 5)),
            Arg::ViAt { lo, step } => {
                let n = Some(get(word, lo, 5)).filter(|&n| n < 16)?;
                match step {
                    Step::Plain => format!("($vi{n})"),
                    Step::Increment => format!("($vi{n}++)"),
                    Step::Decrement => format!("(--$vi{n})"),
                }
            }
            Arg::Vec { lo, n } => vector_name(get(word, lo, 7), n),
            Arg::Mat { lo, n, flip } => matrix_name(get(word, lo, 7) ^ if flip { 0x20 } else { 0 }, n),
            Arg::Split { n } => vector_name(get(word, 16, 5) | ((word & if n == 1 { 3 } else { 1 }) << 5), n),
            Arg::Cond(compares) => {
                let at = word & 0xf;
                (Arg::compares(at) == compares).then(|| CONDITIONS[at as usize].to_owned())?
            }
            // The lanes, when the lanes say every bit; the number otherwise.
            Arg::Source => {
                let bits = word & 0xf_ffff;
                Some(source_text(bits)).filter(|text| source(text) == Some(bits)).unwrap_or_else(|| format!("{bits:#x}"))
            }
            Arg::Sink => {
                let bits = word & 0xfff;
                Some(sink_text(bits)).filter(|text| sink(text) == Some(bits)).unwrap_or_else(|| format!("{bits:#x}"))
            }
            Arg::Rot { n } => {
                let bits = get(word, 16, 5);
                Some(rotation_text(bits, n)).filter(|text| rotation(text, n) == Some(bits)).unwrap_or_else(|| format!("{bits:#x}"))
            }
            Arg::Const => {
                let at = get(word, 16, 5);
                match at.checked_sub(1).and_then(|at| CONSTANTS.get(at as usize)) {
                    Some(name) => (*name).to_owned(),
                    None => format!("{at:#x}"),
                }
            }
            Arg::Half => format!("{:#x}", word & 0xffff),
            Arg::Ctl { lo } => {
                let at = get(word, lo, 7);
                CONTROLS.get(at as usize).map_or_else(|| (at + 128).to_string(), |name| (*name).to_owned())
            }
        })
    }
}

/// A form: a mnemonic, the bits it fixes, and its operands in the order of the text.
#[derive(Debug, Clone)]
pub(crate) struct Spec {
    pub(crate) name: String,
    pub(crate) bits: u32,
    /// The bits no operand fills, which the form fixes.
    pub(crate) mask: u32,
    args: Vec<Arg>,
    /// Whether the mnemonic goes on with a `dest` mask: `vadd.xyz`.
    dest: bool,
}

impl Spec {
    pub(crate) fn new(name: impl Into<String>, bits: u32, args: &[Arg]) -> Spec {
        let covered = args.iter().fold(0, |covered, arg| covered | arg.cover());
        Spec { name: name.into(), bits, mask: !covered, args: args.to_vec(), dest: false }
    }

    /// A form of the R5900's vector unit whose mnemonic ends in the lanes it writes.
    pub(crate) fn dest(name: impl Into<String>, bits: u32, args: &[Arg]) -> Spec {
        let mut spec = Spec::new(name, bits, args);
        spec.mask &= !DEST;
        spec.dest = true;
        spec
    }

    /// Whether the form has an operand that is a branch's target, which a word's text cannot say
    /// without the word's address.
    #[cfg(test)]
    pub(crate) fn branches(&self) -> bool {
        self.args.contains(&Arg::Target)
    }

    /// The bits the mnemonic `name` gives the word when it is this form's: none, or a `dest` mask.
    fn named(&self, name: &str) -> Option<u32> {
        if !self.dest {
            return (name == self.name).then_some(0);
        }
        let (base, lanes) = name.split_once('.')?;
        if base == self.name { dest(lanes) } else { None }
    }

    fn encode(&self, machine: &Machine, head: u32, operands: &[&str], address: u64) -> Result<(u32, Option<Fixup>), Error> {
        if operands.len() != self.args.len() {
            return Err(Error::Operands(format!("`{}` takes {} operands", self.name, self.args.len())));
        }
        let mut word = self.bits | head;
        let mut late = None;
        for (arg, operand) in self.args.iter().zip(operands) {
            match arg.parse(machine, operand)? {
                Piece::Bits(bits) => word |= bits,
                Piece::Late(kind, expr, bits) => {
                    word |= bits;
                    late = Some((kind, expr));
                }
            }
        }
        match late {
            Some((kind, expr)) => kind.place(word, address, expr),
            None => Ok((word, None)),
        }
    }

    fn text(&self, machine: &Machine, word: u32) -> Option<String> {
        let operands: Vec<String> = self.args.iter().map(|arg| arg.print(machine, word)).collect::<Option<_>>()?;
        let head = if self.dest { format!("{}.{}", self.name, dest_text(word)) } else { self.name.clone() };
        Some(if operands.is_empty() { head } else { format!("{head}\t{}", operands.join(", ")) })
    }
}

/// The operands of a line: split at the commas outside parentheses and brackets, each trimmed.
fn operands(text: &str) -> Vec<&str> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (mut depth, mut start) = (0u32, 0);
    for (at, c) in text.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out
}

/// The word of `line` at `address` by the forms of `table`; `None` when none has its mnemonic.
pub(crate) fn encode(table: &[Spec], machine: &Machine, line: &str, address: u64) -> Option<Result<(u32, Option<Fixup>), Error>> {
    let (name, rest) = text::mnemonic(line);
    let operands = operands(rest);
    let mut failure: Option<Error> = None;
    for spec in table {
        let Some(head) = spec.named(name) else { continue };
        match spec.encode(machine, head, &operands, address) {
            Ok(done) => return Some(Ok(done)),
            // What a form of the right shape refused says more than a form of another shape does.
            Err(error) => {
                if failure.is_none() || !matches!(error, Error::Operands(_)) {
                    failure = Some(error);
                }
            }
        }
    }
    failure.map(Err)
}

/// The text of `word` by the first form of `table` that is the word's and can say its operands.
pub(crate) fn text(table: &[Spec], machine: &Machine, word: u32) -> Option<String> {
    table.iter().filter(|spec| word & spec.mask == spec.bits).find_map(|spec| spec.text(machine, word))
}

/// Words of each form of `table` with its operands' bits in several patterns: for a test, which
/// gets each word with the form it was made from.
#[cfg(test)]
pub(crate) fn samples(table: &[Spec]) -> Vec<(&Spec, u32)> {
    const PATTERNS: [u32; 8] = [0, u32::MAX, 0x5555_5555, 0xaaaa_aaaa, 0x1234_5678, 0x0047_1942, 0x01ab_5b6d, 0x00c6_2a91];
    table.iter().flat_map(|spec| PATTERNS.iter().map(move |pattern| (spec, spec.bits | (pattern & !spec.mask)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registers_of_the_vfpu() {
        assert_eq!(vector("S000", 1), Some(0));
        assert_eq!(vector("S023", 1), Some(98));
        assert_eq!(vector("C010", 4), Some(1));
        assert_eq!(vector("C012", 4), Some(0x41));
        assert_eq!(vector("R000", 4), Some(0x20));
        assert_eq!(vector("R100", 4), Some(0x24));
        assert_eq!(vector("C011", 3), Some(0x41));
        assert_eq!(vector("C011", 4), None);
        assert_eq!(vector("C000", 1), None);
        assert_eq!(vector("S000", 2), None);
        assert_eq!(vector("C800", 4), None);
        assert_eq!(matrix("M100", 4), Some(4));
        assert_eq!(matrix("E000", 4), Some(0x20));
        assert_eq!(matrix("M022", 2), Some(0x42));
        for n in 1..=4 {
            for reg in 0..128 {
                assert_eq!(vector(&vector_name(reg, n), n), Some(reg), "a vector of {n}");
                if n > 1 {
                    assert_eq!(matrix(&matrix_name(reg, n), n), Some(reg), "a matrix of {n}");
                }
            }
        }
    }

    #[test]
    fn the_lanes_of_a_prefix() {
        assert_eq!(source("[x,y,z,w]"), Some(0xe4));
        assert_eq!(source("[-y,y,z,w]"), Some(0x01_00e5));
        assert_eq!(source("[x,|y|,z,w]"), Some(0x02e4));
        assert_eq!(source("[x,y,z,1/6]"), Some(0x88e4));
        assert_eq!(source("[3,y,z,w]"), Some(0x11e4));
        assert_eq!(source("[w,y]"), Some(0xe7));
        assert_eq!(source("[x,q]"), None);
        assert_eq!(sink("[_,m,_,_]"), Some(0x200));
        assert_eq!(sink("[_,_,-1:1,_]"), Some(0x30));
        assert_eq!(sink("[0:1]"), Some(0x01));
        assert_eq!(sink("[0:1m,,,]"), Some(0x101));
        for bits in (0..0x10_0000).step_by(0x1357) {
            let bits = bits & 0xf_ffff;
            assert_eq!(source(&source_text(bits)), Some(bits));
        }
    }

    #[test]
    fn the_lanes_of_a_rotation() {
        assert_eq!(rotation("[c,s]", 2), Some(0b0_01_00));
        assert_eq!(rotation("[s,c]", 2), Some(0b0_00_01));
        assert_eq!(rotation("[c,-s]", 2), Some(0b1_01_00));
        assert_eq!(rotation("[0,c,s]", 3), Some(0b0_10_01));
        assert_eq!(rotation("[s,c,s,s]", 4), Some(0b0_01_01));
        assert_eq!(rotation("[c,s,0]", 2), None);
        assert_eq!(rotation("[c,c]", 2), None);
        for n in 2..=4u8 {
            for bits in 0..32 {
                let text = rotation_text(bits, n);
                if let Some(back) = rotation(&text, n) {
                    // The text of a word whose lanes are past the vector says another word.
                    assert_eq!(
                        back == bits,
                        (bits & 3) < u32::from(n) && ((bits >> 2) & 3) < u32::from(n) && !(n == 2 && bits & 3 == (bits >> 2) & 3),
                        "{text}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_half_is_exact_or_refused() {
        assert_eq!(half(1.5), Some(0x3e00));
        assert_eq!(half(-2.0), Some(0xc000));
        assert_eq!(half(f32::INFINITY), Some(0x7c00));
        assert_eq!(half(2f32.powi(-24)), Some(0x0001));
        assert_eq!(half(2f32.powi(-15)), Some(0x0200));
        assert_eq!(half(-0.0), Some(0x8000));
        assert_eq!(half(0.1), None);
        assert_eq!(half(1e6), None);
        assert_eq!(half(2f32.powi(-25)), None);
    }

    #[test]
    fn a_dest_mask_is_lanes_in_order() {
        assert_eq!(dest("xyzw"), Some(0x01e0_0000));
        assert_eq!(dest("xw"), Some(0x0120_0000));
        assert_eq!(dest(""), Some(0));
        assert_eq!(dest("wx"), None);
        assert_eq!(dest_text(0x0120_0000), "xw");
    }
}
