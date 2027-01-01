//! 32-bit ARM in ARM state: the words `ra-asm-arm64`'s ARM decoder reads, written from their
//! text. That decoder has no table of rows and prints no text that says every bit, so the
//! encodings are written out here and held to it by what it decodes: a line assembles to a word
//! the decoder reads as the operation the line says, and [`arm_text`] prints a decoded word as a
//! line that assembles to the same operation.
//!
//! The syntax is the unified one: `adds r0, r1, r2, lsl #3`, `ldrb r0, [r1, -r2, asr #2]!`,
//! `ldmia sp!, {r4-r6, pc}`, the condition last in the mnemonic (`addseq`, `ldrbne`), and a
//! branch's operand the address it goes to. A constant the instruction cannot hold is tried as
//! the other instruction of its pair (`mov` and `mvn`, `add` and `sub`, `cmp` and `cmn`, `and` and
//! `bic`, `adc` and `sbc`). `nop` is `mov r0, r0`, which every processor has.
//!
//! This module also has what the two states share: the parts of a mnemonic, the operands, the
//! printer, and the source text's front ([`source`]), which follows `.arm` and `.thumb`, keeps
//! the literal pools, and hands the generic assembler a text whose instructions are data.

use std::collections::HashMap;
use std::fmt::Write as _;

use ra_asm_arm64::thumb::{Alu, Decoded, Offset, Op, SP, Shift, Source};
use ra_asm_arm64::vfp::Fp;

use crate::reloc::{Fixup, RelocKind};
use crate::source::{Object, Reloc, SourceError};
use crate::text::{self, Expr};
use crate::{Cpu, Error, thumb};

/// 32-bit ARM, little-endian: the ARM7TDMI, the ARM946E-S and the ARM11 of the handhelds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Arm {
    /// Whether the code is Thumb code: the state a source text starts in, and the state of a
    /// line assembled by itself.
    pub thumb: bool,
}

const REGISTERS: [&str; 16] = ["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp", "lr", "pc"];

/// The conditions by their number, and the second names two of them have.
const CONDITIONS: [&str; 15] = ["eq", "ne", "cs", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le", "al"];

const DATA: [&str; 16] = ["and", "eor", "sub", "rsb", "add", "adc", "sbc", "rsc", "tst", "teq", "cmp", "cmn", "orr", "mov", "bic", "mvn"];

/// The mnemonics without `s` and condition, and whether each takes the `s`.
const BASES: &[(&str, bool)] = &[
    ("and", true),
    ("eor", true),
    ("sub", true),
    ("rsb", true),
    ("add", true),
    ("adc", true),
    ("sbc", true),
    ("rsc", true),
    ("orr", true),
    ("bic", true),
    ("mov", true),
    ("mvn", true),
    ("tst", false),
    ("teq", false),
    ("cmp", false),
    ("cmn", false),
    ("lsl", true),
    ("lsr", true),
    ("asr", true),
    ("ror", true),
    ("rrx", true),
    ("mul", true),
    ("mla", true),
    ("mls", false),
    ("umull", true),
    ("umlal", true),
    ("smull", true),
    ("smlal", true),
    ("smulbb", false),
    ("smulbt", false),
    ("smultb", false),
    ("smultt", false),
    ("smlabb", false),
    ("smlabt", false),
    ("smlatb", false),
    ("smlatt", false),
    ("smulwb", false),
    ("smulwt", false),
    ("smlawb", false),
    ("smlawt", false),
    ("smlalbb", false),
    ("smlalbt", false),
    ("smlaltb", false),
    ("smlaltt", false),
    ("qadd", false),
    ("qsub", false),
    ("qdadd", false),
    ("qdsub", false),
    ("clz", false),
    ("smmul", false),
    ("smmulr", false),
    ("sdiv", false),
    ("udiv", false),
    ("sxtb", false),
    ("sxth", false),
    ("uxtb", false),
    ("uxth", false),
    ("ubfx", false),
    ("sbfx", false),
    ("bfi", false),
    ("bfc", false),
    ("rev", false),
    ("rev16", false),
    ("revsh", false),
    ("rbit", false),
    ("ssat", false),
    ("usat", false),
    ("movw", false),
    ("movt", false),
    ("ldr", false),
    ("ldrb", false),
    ("ldrh", false),
    ("ldrsb", false),
    ("ldrsh", false),
    ("ldrd", false),
    ("ldrt", false),
    ("ldrbt", false),
    ("str", false),
    ("strb", false),
    ("strh", false),
    ("strd", false),
    ("strt", false),
    ("strbt", false),
    ("ldrex", false),
    ("strex", false),
    ("swp", false),
    ("swpb", false),
    ("ldm", false),
    ("ldmia", false),
    ("ldmib", false),
    ("ldmda", false),
    ("ldmdb", false),
    ("ldmfd", false),
    ("ldmed", false),
    ("ldmfa", false),
    ("ldmea", false),
    ("stm", false),
    ("stmia", false),
    ("stmib", false),
    ("stmda", false),
    ("stmdb", false),
    ("stmfd", false),
    ("stmed", false),
    ("stmfa", false),
    ("stmea", false),
    ("push", false),
    ("pop", false),
    ("b", false),
    ("bl", false),
    ("bx", false),
    ("blx", false),
    ("svc", false),
    ("swi", false),
    ("bkpt", false),
    ("udf", false),
    ("mrs", false),
    ("msr", false),
    ("mrc", false),
    ("mcr", false),
    ("adr", false),
    ("nop", false),
    ("pld", false),
];

/// The mnemonics of the VFP unit, without condition and width.
const VFP: &[(&str, bool)] = &[
    ("vadd", false),
    ("vsub", false),
    ("vmul", false),
    ("vnmul", false),
    ("vdiv", false),
    ("vmla", false),
    ("vmls", false),
    ("vnmla", false),
    ("vnmls", false),
    ("vmov", false),
    ("vabs", false),
    ("vneg", false),
    ("vsqrt", false),
    ("vcmp", false),
    ("vcmpe", false),
    ("vcvt", false),
    ("vcvtr", false),
    ("vmrs", false),
    ("vmsr", false),
    ("vldr", false),
    ("vstr", false),
    ("vldm", false),
    ("vldmia", false),
    ("vldmdb", false),
    ("vstm", false),
    ("vstmia", false),
    ("vstmdb", false),
    ("vpush", false),
    ("vpop", false),
];

pub(crate) fn bad(what: &str) -> Error {
    Error::Operands(what.to_owned())
}

/// The number of a condition: its name, or `hs` and `lo` for `cs` and `cc`.
fn condition(text: &str) -> Option<u32> {
    match text {
        "hs" => Some(2),
        "lo" => Some(3),
        _ => CONDITIONS.iter().position(|&name| name == text).map(|at| at as u32),
    }
}

/// A mnemonic as its parts.
pub(crate) struct Name {
    pub(crate) base: &'static str,
    /// Whether an `s` follows the base: the instruction sets the flags.
    pub(crate) s: bool,
    pub(crate) cond: Option<u32>,
}

/// The parts of a lower-case mnemonic: the longest of `bases` it starts with that leaves an `s`
/// the base takes, a condition, both or nothing. `bls` is `b` and `ls`, since `bl` takes no `s`.
pub(crate) fn name(mnemonic: &str, bases: &[(&'static str, bool)]) -> Option<Name> {
    let mut best: Option<Name> = None;
    for &(base, flags) in bases {
        let Some(rest) = mnemonic.strip_prefix(base) else { continue };
        let (s, rest) = match rest.strip_prefix('s') {
            Some(after) if flags && (after.is_empty() || condition(after).is_some()) => (true, after),
            _ => (false, rest),
        };
        let cond = if rest.is_empty() {
            None
        } else {
            match condition(rest) {
                Some(cond) => Some(cond),
                None => continue,
            }
        };
        if best.as_ref().is_none_or(|best| base.len() > best.base.len()) {
            best = Some(Name { base, s, cond });
        }
    }
    best
}

/// The operands of a line: split at the commas outside brackets, braces and parentheses.
pub(crate) fn split(text: &str) -> Vec<&str> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (mut depth, mut start) = (0u32, 0);
    for (at, c) in text.char_indices() {
        match c {
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth = depth.saturating_sub(1),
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

/// The number of a core register: `r0` to `r15`, or one of the names the high ones have.
pub(crate) fn reg(text: &str) -> Option<u32> {
    let text = text.trim().to_ascii_lowercase();
    Some(match text.as_str() {
        "sb" => 9,
        "sl" => 10,
        "fp" => 11,
        "ip" => 12,
        "sp" => 13,
        "lr" => 14,
        "pc" => 15,
        _ => {
            let digits = text.strip_prefix('r')?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || (digits.len() > 1 && digits.starts_with('0')) {
                return None;
            }
            digits.parse::<u32>().ok().filter(|&n| n < 16)?
        }
    })
}

pub(crate) fn r(text: &str) -> Result<u32, Error> {
    reg(text).ok_or_else(|| bad(text))
}

/// The registers of `ops`, which must be `N` of them.
fn regs<const N: usize>(ops: &[&str], rest: &str) -> Result<[u32; N], Error> {
    let ops: [&str; N] = ops.try_into().map_err(|_| bad(rest))?;
    let mut out = [0; N];
    for (slot, text) in out.iter_mut().zip(ops) {
        *slot = r(text)?;
    }
    Ok(out)
}

/// The number after a `#`.
pub(crate) fn number(text: &str) -> Result<i64, Error> {
    text.trim().strip_prefix('#').and_then(text::number).ok_or_else(|| bad(text))
}

/// `value` as a field's bits when it is below `limit` and not negative.
pub(crate) fn within(value: i64, limit: i64) -> Result<u32, Error> {
    if (0..limit).contains(&value) { Ok(value as u32) } else { Err(Error::Range(format!("{value} is not from 0 to {}", limit - 1))) }
}

/// A number of 32 bits, written signed or unsigned.
fn word_of(value: i64) -> Result<u32, Error> {
    if (-(1i64 << 31)..(1i64 << 32)).contains(&value) {
        Ok(value as u32)
    } else {
        Err(Error::Range(format!("{value:#x} is no 32-bit number")))
    }
}

/// The twelve bits that hold `value` as eight bits rotated right by an even count: the count's
/// half above the eight. The least rotation that does it, as the assemblers choose.
pub(crate) fn rotated(value: u32) -> Option<u32> {
    (0..16).find_map(|rotation| {
        let eight = value.rotate_left(2 * rotation);
        (eight < 256).then_some(rotation << 8 | eight)
    })
}

/// What a branch or a literal load names: a number or a symbol, and no register.
pub(crate) fn place(text: &str) -> Result<Expr, Error> {
    if reg(text).is_some() {
        return Err(bad(text));
    }
    text::expr(text).ok_or_else(|| bad(text))
}

/// `word` holding the distance to what `expr` names. With no address, in a source text, a
/// number is an offset in the section and waits like a symbol, under no name.
pub(crate) fn target(kind: RelocKind, word: u32, address: Option<u64>, expr: Expr) -> Result<(u32, Option<Fixup>), Error> {
    match (expr, address) {
        (Expr::Num(value), None) => Ok((word, Some(Fixup { kind, symbol: String::new(), addend: value }))),
        (expr, address) => kind.place(word, address.unwrap_or(0), expr),
    }
}

/// The bits 11 to 4 of a shift: `lsl #3`, `asr r2`, `rrx`. A right shift by thirty-two is the
/// count zero.
fn shift_bits(text: &str) -> Result<u32, Error> {
    let lower = text.trim().to_ascii_lowercase();
    if lower == "rrx" {
        return Ok(3 << 5);
    }
    let kind = match lower.get(..3) {
        Some("lsl") => 0,
        Some("lsr") => 1,
        Some("asr") => 2,
        Some("ror") => 3,
        _ => return Err(bad(text)),
    };
    let by = lower[3..].trim();
    if let Some(rs) = reg(by) {
        return Ok(rs << 8 | kind << 5 | 0x10);
    }
    let count = number(by)?;
    let fits = match kind {
        0 => (0..32).contains(&count),
        3 => (1..32).contains(&count),
        _ => (1..=32).contains(&count),
    };
    if !fits {
        return Err(Error::Range(format!("no shift is `{text}`")));
    }
    Ok((count as u32 % 32) << 7 | kind << 5)
}

fn is_shift(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower == "rrx"
        || matches!(lower.get(..3), Some("lsl" | "lsr" | "asr" | "ror")) && lower[3..].starts_with(|c: char| c.is_whitespace() || c == '#')
}

/// The offset of a load or a store.
pub(crate) enum Off {
    Imm(i64),
    /// A register, added or taken away, with the bits 11 to 5 of its shift.
    Reg {
        rm: u32,
        subtract: bool,
        shift: u32,
    },
}

/// Where a load or a store reads or writes: `[rn]`, `[rn, offset]`, `[rn, offset]!` or
/// `[rn], offset`.
pub(crate) struct Address {
    pub(crate) rn: u32,
    pub(crate) offset: Off,
    /// The offset is added before the access.
    pub(crate) pre: bool,
    /// The base register is left at the address with the offset added.
    pub(crate) wback: bool,
}

fn offset_of(parts: &[&str]) -> Result<Off, Error> {
    let register = |text: &str| {
        let (text, subtract) = match text.strip_prefix('-') {
            Some(rest) => (rest, true),
            None => (text.strip_prefix('+').unwrap_or(text), false),
        };
        r(text).map(|rm| (rm, subtract))
    };
    match *parts {
        [value] if value.starts_with('#') => Ok(Off::Imm(number(value)?)),
        [rm] => register(rm).map(|(rm, subtract)| Off::Reg { rm, subtract, shift: 0 }),
        [rm, shift] => {
            let (rm, subtract) = register(rm)?;
            let shift = shift_bits(shift)?;
            // A load's register is shifted by a constant alone.
            if shift & 0x10 != 0 { Err(bad(parts[1])) } else { Ok(Off::Reg { rm, subtract, shift }) }
        }
        _ => Err(bad(parts.first().copied().unwrap_or(""))),
    }
}

pub(crate) fn address_of(ops: &[&str]) -> Result<Address, Error> {
    let [first, after @ ..] = ops else { return Err(bad("")) };
    let (inside, bang) = match first.strip_suffix('!') {
        Some(rest) => (rest.trim_end(), true),
        None => (*first, false),
    };
    let inside = inside.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).ok_or_else(|| bad(first))?;
    let parts = split(inside);
    let rn = r(parts.first().copied().unwrap_or(""))?;
    if parts.len() > 1 {
        if !after.is_empty() {
            return Err(bad(first));
        }
        return Ok(Address { rn, offset: offset_of(&parts[1..])?, pre: true, wback: bang });
    }
    match (bang, after.is_empty()) {
        (false, true) => Ok(Address { rn, offset: Off::Imm(0), pre: true, wback: false }),
        (false, false) => Ok(Address { rn, offset: offset_of(after)?, pre: false, wback: true }),
        (true, _) => Err(bad(first)),
    }
}

/// `[rn]` alone.
fn bare(text: &str) -> Result<u32, Error> {
    text.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).ok_or_else(|| bad(text)).and_then(r)
}

/// `{r0, r4-r6, lr}` as its sixteen bits, and whether a `^` follows it.
pub(crate) fn reglist(text: &str) -> Result<(u32, bool), Error> {
    let (list, user) = match text.trim().strip_suffix('^') {
        Some(rest) => (rest.trim_end(), true),
        None => (text.trim(), false),
    };
    let inside = list.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')).ok_or_else(|| bad(text))?;
    let mut bits = 0;
    for part in inside.split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last) = (r(first)?, r(last)?);
        if first > last {
            return Err(bad(part));
        }
        for n in first..=last {
            bits |= 1 << n;
        }
    }
    Ok((bits, user))
}

/// A data-processing instruction's operands: the registers and the second source.
fn data(opcode: u32, s: bool, ops: &[&str], rest: &str) -> Result<u32, Error> {
    let compares = (8..12).contains(&opcode);
    let unary = opcode == 13 || opcode == 15;
    let [first, after @ ..] = ops else { return Err(bad(rest)) };
    let first = r(first)?;
    let (rd, rn, src) = if compares {
        (0, first, after)
    } else if unary {
        (first, 0, after)
    } else if after.len() >= 2 && !after[0].starts_with('#') && !is_shift(after[1]) {
        (first, r(after[0])?, &after[1..])
    } else {
        // Two operands: the first register is the target and the first source.
        (first, first, after)
    };
    let mut opcode = opcode;
    let src = match *src {
        [value] if value.starts_with('#') => {
            let value = word_of(number(value)?)?;
            // The other instruction of the pair, with the constant the other way round.
            let other = match opcode {
                13 => Some((15, !value)),
                15 => Some((13, !value)),
                0 => Some((14, !value)),
                14 => Some((0, !value)),
                5 => Some((6, !value)),
                6 => Some((5, !value)),
                4 => Some((2, value.wrapping_neg())),
                2 => Some((4, value.wrapping_neg())),
                10 => Some((11, value.wrapping_neg())),
                11 => Some((10, value.wrapping_neg())),
                _ => None,
            };
            let bits = rotated(value).or_else(|| {
                let (swapped, value) = other?;
                let bits = rotated(value)?;
                opcode = swapped;
                Some(bits)
            });
            1 << 25 | bits.ok_or_else(|| Error::Range(format!("{value:#x} is not eight bits rotated by an even count")))?
        }
        [value, rotation] if value.starts_with('#') => {
            let (value, rotation) = (within(number(value)?, 256)?, within(number(rotation)?, 32)?);
            if rotation & 1 != 0 {
                return Err(Error::Range(format!("the rotation {rotation} is odd")));
            }
            1 << 25 | (rotation / 2) << 8 | value
        }
        [rm] => r(rm)?,
        [rm, shift] => r(rm)? | shift_bits(shift)?,
        _ => return Err(bad(rest)),
    };
    Ok(opcode << 21 | u32::from(s || compares) << 20 | rn << 16 | rd << 12 | src)
}

/// The bit 22 and the four bits at 16 of `msr`: which status register, and which of its bytes.
fn status_fields(text: &str) -> Result<u32, Error> {
    let lower = text.trim().to_ascii_lowercase();
    let (register, fields) = lower.split_once('_').unwrap_or((&lower, ""));
    let saved = match register {
        "cpsr" | "apsr" => 0,
        "spsr" => 1 << 22,
        _ => return Err(bad(text)),
    };
    let mask = match (register, fields) {
        ("cpsr" | "spsr", "" | "all") => 9,
        (_, "flg" | "nzcvq") => 8,
        ("cpsr" | "spsr", "ctl") => 1,
        ("cpsr" | "spsr", letters) => {
            let mut mask = 0;
            for letter in letters.chars() {
                mask |= match letter {
                    'c' => 1,
                    'x' => 2,
                    's' => 4,
                    'f' => 8,
                    _ => return Err(bad(text)),
                };
            }
            mask
        }
        _ => return Err(bad(text)),
    };
    Ok(saved | mask << 16)
}

/// The word of one line of ARM code at `address`, and the symbol it names when it names one.
pub(crate) fn encode(line: &str, address: Option<u64>) -> Result<(u32, Option<Fixup>), Error> {
    let (mnemonic, rest) = text::mnemonic(line);
    let mnemonic = mnemonic.to_ascii_lowercase();
    if mnemonic.starts_with('v') {
        return vfp(&mnemonic, rest).map(|word| (word, None));
    }
    let Some(name) = name(&mnemonic, BASES) else { return Err(Error::Mnemonic(mnemonic)) };
    let ops = split(rest);
    let cond = name.cond.unwrap_or(14) << 28;
    let no = || bad(rest);
    // The forms that have no condition.
    let always = || if name.cond.is_none() { Ok(()) } else { Err(Error::Mnemonic(mnemonic.clone())) };
    let s = u32::from(name.s) << 20;
    let base = name.base;
    if let Some(opcode) = DATA.iter().position(|&data| data == base) {
        return Ok((cond | data(opcode as u32, name.s, &ops, rest)?, None));
    }
    // Which half of each source a multiply of halves takes: the top one's bit is set.
    let half = |at: usize| u32::from(base.as_bytes()[at] == b't');
    let word = match base {
        "lsl" | "lsr" | "asr" | "ror" => {
            let (rd, rm, by) = match ops[..] {
                [rd, by] => (rd, rd, by),
                [rd, rm, by] => (rd, rm, by),
                _ => return Err(no()),
            };
            0x01a0_0000 | s | r(rd)? << 12 | shift_bits(&format!("{base} {by}"))? | r(rm)?
        }
        "rrx" => {
            let [rd, rm] = regs(&ops, rest)?;
            0x01a0_0060 | s | rd << 12 | rm
        }
        "mul" => {
            let (rd, rn, rm) = match ops[..] {
                [rd, rm] => (r(rd)?, r(rd)?, r(rm)?),
                _ => regs::<3>(&ops, rest)?.into(),
            };
            0x90 | s | rd << 16 | rm << 8 | rn
        }
        "mla" | "mls" => {
            let [rd, rn, rm, ra] = regs(&ops, rest)?;
            (if base == "mla" { 0x0020_0090 } else { 0x0060_0090 }) | s | rd << 16 | ra << 12 | rm << 8 | rn
        }
        "umull" | "umlal" | "smull" | "smlal" => {
            let [lo, hi, rn, rm] = regs(&ops, rest)?;
            let kind = match base {
                "umull" => 4,
                "umlal" => 5,
                "smull" => 6,
                _ => 7,
            };
            0x90 | kind << 21 | s | hi << 16 | lo << 12 | rm << 8 | rn
        }
        "smulbb" | "smulbt" | "smultb" | "smultt" => {
            let [rd, rn, rm] = regs(&ops, rest)?;
            0x0160_0080 | rd << 16 | rm << 8 | half(5) << 6 | half(4) << 5 | rn
        }
        "smlabb" | "smlabt" | "smlatb" | "smlatt" => {
            let [rd, rn, rm, ra] = regs(&ops, rest)?;
            0x0100_0080 | rd << 16 | ra << 12 | rm << 8 | half(5) << 6 | half(4) << 5 | rn
        }
        "smulwb" | "smulwt" => {
            let [rd, rn, rm] = regs(&ops, rest)?;
            0x0120_00a0 | rd << 16 | rm << 8 | half(5) << 6 | rn
        }
        "smlawb" | "smlawt" => {
            let [rd, rn, rm, ra] = regs(&ops, rest)?;
            0x0120_0080 | rd << 16 | ra << 12 | rm << 8 | half(5) << 6 | rn
        }
        "smlalbb" | "smlalbt" | "smlaltb" | "smlaltt" => {
            let [lo, hi, rn, rm] = regs(&ops, rest)?;
            0x0140_0080 | hi << 16 | lo << 12 | rm << 8 | half(6) << 6 | half(5) << 5 | rn
        }
        "qadd" | "qsub" | "qdadd" | "qdsub" => {
            let [rd, rm, rn] = regs(&ops, rest)?;
            0x0100_0050 | u32::from(base.starts_with("qd")) << 22 | u32::from(base.ends_with("sub")) << 21 | rn << 16 | rd << 12 | rm
        }
        "clz" => {
            let [rd, rm] = regs(&ops, rest)?;
            0x016f_0f10 | rd << 12 | rm
        }
        "smmul" | "smmulr" => {
            let [rd, rn, rm] = regs(&ops, rest)?;
            0x0750_f010 | u32::from(base == "smmulr") << 5 | rd << 16 | rm << 8 | rn
        }
        "sdiv" | "udiv" => {
            let [rd, rn, rm] = regs(&ops, rest)?;
            0x0710_f010 | u32::from(base == "udiv") << 21 | rd << 16 | rm << 8 | rn
        }
        "sxtb" | "sxth" | "uxtb" | "uxth" => {
            let (rd, rm, rotation) = match ops[..] {
                [rd, rm] => (rd, rm, 0),
                [rd, rm, rotation] => {
                    let lower = rotation.to_ascii_lowercase();
                    let count = number(lower.strip_prefix("ror").ok_or_else(no)?)?;
                    if !matches!(count, 0 | 8 | 16 | 24) {
                        return Err(Error::Range(format!("no rotation by bytes is `{rotation}`")));
                    }
                    (rd, rm, count as u32 / 8)
                }
                _ => return Err(no()),
            };
            let kind = u32::from(base.starts_with('u')) << 22 | u32::from(base.ends_with('h')) << 20;
            0x06af_0070 | kind | r(rd)? << 12 | rotation << 10 | r(rm)?
        }
        "ubfx" | "sbfx" => {
            let [rd, rn, lsb, width] = ops[..] else { return Err(no()) };
            let lsb = within(number(lsb)?, 32)?;
            let width = within(number(width)? - 1, i64::from(32 - lsb))?;
            0x07a0_0050 | u32::from(base == "ubfx") << 22 | width << 16 | r(rd)? << 12 | lsb << 7 | r(rn)?
        }
        "bfi" | "bfc" => {
            let (rd, rn, lsb, width) = match ops[..] {
                [rd, rn, lsb, width] if base == "bfi" => (rd, r(rn)?, lsb, width),
                [rd, lsb, width] if base == "bfc" => (rd, 15, lsb, width),
                _ => return Err(no()),
            };
            let lsb = within(number(lsb)?, 32)?;
            let msb = lsb + within(number(width)? - 1, i64::from(32 - lsb))?;
            0x07c0_0010 | msb << 16 | r(rd)? << 12 | lsb << 7 | rn
        }
        "rev" | "rev16" | "revsh" | "rbit" => {
            let [rd, rm] = regs(&ops, rest)?;
            let kind = match base {
                "rev" => 0x06bf_0f30,
                "rev16" => 0x06bf_0fb0,
                "rbit" => 0x06ff_0f30,
                _ => 0x06ff_0fb0,
            };
            kind | rd << 12 | rm
        }
        "ssat" | "usat" => {
            let (rd, bits, rn, shift) = match ops[..] {
                [rd, bits, rn] => (rd, bits, rn, 0),
                [rd, bits, rn, shift] => (rd, bits, rn, shift_bits(shift)?),
                _ => return Err(no()),
            };
            // Left, or right with the sign: the one bit at six says which.
            if shift & 0x30 != 0 {
                return Err(no());
            }
            let unsigned = base == "usat";
            let bits = within(number(bits)? - i64::from(!unsigned), 32)?;
            0x06a0_0010 | u32::from(unsigned) << 22 | bits << 16 | r(rd)? << 12 | shift | r(rn)?
        }
        "movw" | "movt" => {
            let [rd, value] = ops[..] else { return Err(no()) };
            let value = within(number(value)?, 1 << 16)?;
            0x0300_0000 | u32::from(base == "movt") << 22 | (value >> 12) << 16 | r(rd)? << 12 | value & 0xfff
        }
        "ldr" | "str" | "ldrb" | "strb" | "ldrt" | "strt" | "ldrbt" | "strbt" => {
            let (load, byte, user) = (base.starts_with('l'), base[3..].starts_with('b'), base.ends_with('t'));
            let [rt, at @ ..] = &ops[..] else { return Err(no()) };
            let bits = 0x0400_0000 | u32::from(byte) << 22 | u32::from(load) << 20 | r(rt)? << 12;
            if let [to] = at
                && !to.starts_with('[')
            {
                if user {
                    return Err(no());
                }
                return target(RelocKind::ArmLiteral12, cond | bits | 0x018f_0000, address, place(to)?);
            }
            let a = address_of(at)?;
            // The unprivileged ones add their offset after the access, always.
            if user && a.pre && (a.wback || !matches!(a.offset, Off::Imm(0))) {
                return Err(no());
            }
            let (p, w) = if user { (0, 1) } else { (u32::from(a.pre), u32::from(a.pre && a.wback)) };
            let offset = match a.offset {
                Off::Imm(value) => u32::from(value >= 0) << 23 | within(value.abs(), 4096)?,
                Off::Reg { rm, subtract, shift } => 1 << 25 | u32::from(!subtract) << 23 | shift | rm,
            };
            bits | p << 24 | w << 21 | a.rn << 16 | offset
        }
        "ldrh" | "strh" | "ldrsb" | "ldrsh" | "ldrd" | "strd" => {
            let (load, kind) = match base {
                "ldrh" => (1, 1),
                "ldrsb" => (1, 2),
                "ldrsh" => (1, 3),
                "strh" => (0, 1),
                "ldrd" => (0, 2),
                _ => (0, 3),
            };
            let [rt, at @ ..] = &ops[..] else { return Err(no()) };
            let rt = r(rt)?;
            let mut at = at;
            if base.ends_with('d') {
                if rt & 1 != 0 {
                    return Err(Error::Operands(format!("a pair starts at an even register, and `{}` is none", ops[0])));
                }
                // The second register may be written: it is the one after the first.
                if let [second, after @ ..] = at
                    && !second.starts_with('[')
                {
                    if r(second)? != rt + 1 {
                        return Err(bad(second));
                    }
                    at = after;
                }
            }
            let a = address_of(at)?;
            let offset = match a.offset {
                Off::Imm(value) => {
                    let size = within(value.abs(), 256)?;
                    1 << 22 | u32::from(value >= 0) << 23 | (size >> 4) << 8 | size & 15
                }
                Off::Reg { rm, subtract, shift: 0 } => u32::from(!subtract) << 23 | rm,
                Off::Reg { .. } => return Err(no()),
            };
            0x90 | u32::from(a.pre) << 24 | u32::from(a.pre && a.wback) << 21 | load << 20 | a.rn << 16 | rt << 12 | kind << 5 | offset
        }
        "ldrex" => {
            let [rt, at] = ops[..] else { return Err(no()) };
            0x0190_0f9f | bare(at)? << 16 | r(rt)? << 12
        }
        "strex" => {
            let [rd, rt, at] = ops[..] else { return Err(no()) };
            0x0180_0f90 | bare(at)? << 16 | r(rd)? << 12 | r(rt)?
        }
        "swp" | "swpb" => {
            let [rt, rt2, at] = ops[..] else { return Err(no()) };
            0x0100_0090 | u32::from(base == "swpb") << 22 | bare(at)? << 16 | r(rt)? << 12 | r(rt2)?
        }
        "push" | "pop" => {
            let [list] = ops[..] else { return Err(no()) };
            let (list, user) = reglist(list)?;
            if user || list == 0 {
                return Err(no());
            }
            (if base == "pop" { 0x08bd_0000 } else { 0x092d_0000 }) | list
        }
        _ if base.starts_with("ldm") || base.starts_with("stm") => {
            let load = base.starts_with('l');
            // Before or after, up or down; a stack's name says it by what the stack is.
            let (p, u) = match (&base[3..], load) {
                ("" | "ia", _) | ("fd", true) | ("ea", false) => (0, 1),
                ("ib", _) | ("ed", true) | ("fa", false) => (1, 1),
                ("da", _) | ("fa", true) | ("ed", false) => (0, 0),
                _ => (1, 0),
            };
            let [rn, list] = ops[..] else { return Err(no()) };
            let (rn, wback) = match rn.strip_suffix('!') {
                Some(rn) => (r(rn)?, 1),
                None => (r(rn)?, 0),
            };
            let (list, user) = reglist(list)?;
            if list == 0 {
                return Err(no());
            }
            0x0800_0000 | p << 24 | u << 23 | u32::from(user) << 22 | wback << 21 | u32::from(load) << 20 | rn << 16 | list
        }
        "b" | "bl" => {
            let [to] = ops[..] else { return Err(no()) };
            let word = cond | if base == "bl" { 0x0b00_0000 } else { 0x0a00_0000 };
            return target(RelocKind::ArmBranch24, word, address, place(to)?);
        }
        "bx" => {
            let [rm] = regs(&ops, rest)?;
            0x012f_ff10 | rm
        }
        "blx" => {
            let [to] = ops[..] else { return Err(no()) };
            let Some(rm) = reg(to) else {
                always()?;
                return target(RelocKind::ArmBlx24, 0xfa00_0000, address, place(to)?);
            };
            0x012f_ff30 | rm
        }
        "svc" | "swi" => {
            let [value] = ops[..] else { return Err(no()) };
            0x0f00_0000 | within(number(value)?, 1 << 24)?
        }
        "bkpt" | "udf" => {
            always()?;
            let [value] = ops[..] else { return Err(no()) };
            let value = within(number(value)?, 1 << 16)?;
            (if base == "bkpt" { 0x0120_0070 } else { 0x07f0_00f0 }) | (value >> 4) << 8 | value & 15
        }
        "mrs" => {
            let [rd, from] = ops[..] else { return Err(no()) };
            let saved = match from.to_ascii_lowercase().as_str() {
                "cpsr" | "apsr" => 0,
                "spsr" => 1 << 22,
                _ => return Err(bad(from)),
            };
            0x010f_0000 | saved | r(rd)? << 12
        }
        "msr" => {
            let [to, from] = ops[..] else { return Err(no()) };
            let fields = status_fields(to)?;
            if from.starts_with('#') {
                let value = word_of(number(from)?)?;
                0x0320_f000
                    | fields
                    | rotated(value).ok_or_else(|| Error::Range(format!("{value:#x} is not eight bits rotated by an even count")))?
            } else {
                0x0120_f000 | fields | r(from)?
            }
        }
        "mrc" | "mcr" => {
            let (cp, opc1, rt, crn, crm, opc2) = match ops[..] {
                [cp, opc1, rt, crn, crm] => (cp, opc1, rt, crn, crm, "0"),
                [cp, opc1, rt, crn, crm, opc2] => (cp, opc1, rt, crn, crm, opc2),
                _ => return Err(no()),
            };
            // `p15`, `c7`: a letter and a number below sixteen.
            let numbered = |text: &str, letter: char| {
                let digits = text.strip_prefix(letter).or_else(|| text.strip_prefix(letter.to_ascii_uppercase()));
                digits.and_then(text::number).ok_or_else(|| bad(text)).and_then(|n| within(n, 16))
            };
            let plain = |text: &str| text::number(text.trim_start_matches('#')).ok_or_else(|| bad(text)).and_then(|n| within(n, 8));
            0x0e00_0010
                | plain(opc1)? << 21
                | u32::from(base == "mrc") << 20
                | numbered(crn, 'c')? << 16
                | r(rt)? << 12
                | numbered(cp, 'p')? << 8
                | plain(opc2)? << 5
                | numbered(crm, 'c')?
        }
        "adr" => {
            let [rd, to] = ops[..] else { return Err(no()) };
            return target(RelocKind::ArmAdr, cond | 0x028f_0000 | r(rd)? << 12, address, place(to)?);
        }
        "nop" => {
            if !ops.is_empty() {
                return Err(no());
            }
            0x01a0_0000
        }
        "pld" => {
            always()?;
            let a = address_of(&ops)?;
            if !a.pre || a.wback {
                return Err(no());
            }
            match a.offset {
                Off::Imm(value) => 0xf550_f000 | u32::from(value >= 0) << 23 | a.rn << 16 | within(value.abs(), 4096)?,
                Off::Reg { rm, subtract, shift } => 0xf750_f000 | u32::from(!subtract) << 23 | a.rn << 16 | shift | rm,
            }
        }
        _ => return Err(Error::Mnemonic(mnemonic)),
    };
    Ok((cond | word, None))
}

// region The VFP unit

/// A register of the unit: whether it is a double, and its number.
fn fp_reg(text: &str) -> Option<(bool, u32)> {
    let lower = text.trim().to_ascii_lowercase();
    let double = match lower.as_bytes().first()? {
        b'd' => true,
        b's' => false,
        _ => return None,
    };
    let digits = &lower[1..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || (digits.len() > 1 && digits.starts_with('0')) {
        return None;
    }
    digits.parse::<u32>().ok().filter(|&n| n < 32).map(|n| (double, n))
}

/// A register's number in a field of four bits at `four` and the bit at `one` that widens it:
/// the low bit of a single's number, the high one of a double's.
fn fp_field(double: bool, n: u32, four: u32, one: u32) -> u32 {
    if double { (n & 15) << four | (n >> 4) << one } else { (n >> 1) << four | (n & 1) << one }
}

fn vd(double: bool, n: u32) -> u32 {
    fp_field(double, n, 12, 22)
}

fn vn(double: bool, n: u32) -> u32 {
    fp_field(double, n, 16, 7)
}

fn vm(double: bool, n: u32) -> u32 {
    fp_field(double, n, 0, 5)
}

/// The number the eight bits of a `vmov` of a constant stand for, as the decoder expands them.
fn fp_constant(double: bool, imm: u32) -> u64 {
    let (sign, low, fraction) = (u64::from(imm >> 7), u64::from((imm >> 4) & 7), u64::from(imm & 15));
    let top = (low >> 2) ^ 1;
    let fill = low >> 2;
    if double {
        sign << 63 | top << 62 | (if fill == 1 { 0xff } else { 0 }) << 54 | (low & 3) << 52 | fraction << 48
    } else {
        sign << 31 | top << 30 | (if fill == 1 { 0x1f } else { 0 }) << 25 | (low & 3) << 23 | fraction << 19
    }
}

/// The eight bits of `#1.0`, `#-0.5`: one of the 256 numbers a `vmov` holds.
fn fp_immediate(double: bool, text: &str) -> Result<u32, Error> {
    let value: f64 = text.trim().strip_prefix('#').and_then(|digits| digits.trim().parse().ok()).ok_or_else(|| bad(text))?;
    let bits = if double { value.to_bits() } else { u64::from((value as f32).to_bits()) };
    (0..256)
        .find(|&imm| fp_constant(double, imm) == bits && (double || f64::from(value as f32).to_bits() == value.to_bits()))
        .ok_or_else(|| Error::Range(format!("{value} is not a number a `vmov` holds")))
}

/// `{d8-d10}`, `{s0, s1}`: the width, the first register and how many follow each other.
fn fp_list(text: &str) -> Result<(bool, u32, u32), Error> {
    let inside = text.trim().strip_prefix('{').and_then(|rest| rest.strip_suffix('}')).ok_or_else(|| bad(text))?;
    let mut run: Option<(bool, u32, u32)> = None;
    for part in inside.split(',') {
        let one = |text: &str| fp_reg(text).ok_or_else(|| bad(text));
        let ((double, first), (same, last)) = match part.split_once('-') {
            Some((first, last)) => (one(first)?, one(last)?),
            None => (one(part)?, one(part)?),
        };
        if same != double || last < first {
            return Err(bad(part));
        }
        run = Some(match run {
            None => (double, first, last - first + 1),
            Some((width, start, count)) if width == double && start + count == first => (width, start, count + last - first + 1),
            Some(_) => return Err(Error::Operands(format!("the registers of `{text}` do not follow each other"))),
        });
    }
    run.ok_or_else(|| bad(text))
}

/// The word of one line of the VFP unit's.
fn vfp(mnemonic: &str, rest: &str) -> Result<u32, Error> {
    let (head, kinds) = mnemonic.split_once('.').unwrap_or((mnemonic, ""));
    let unknown = || Error::Mnemonic(mnemonic.to_owned());
    let name = name(head, VFP).ok_or_else(unknown)?;
    let ops = split(rest);
    let no = || bad(rest);
    let fp = |text: &str| fp_reg(text).ok_or_else(|| bad(text));
    let wide = |double: bool| u32::from(double) << 8;
    // The width the mnemonic may say is the registers'.
    let sized = |double: bool| match kinds {
        "" => Ok(()),
        "f32" if !double => Ok(()),
        "f64" if double => Ok(()),
        _ => Err(unknown()),
    };
    let base = name.base;
    let word = match base {
        "vadd" | "vsub" | "vmul" | "vnmul" | "vdiv" | "vmla" | "vmls" | "vnmla" | "vnmls" => {
            let bits = match base {
                "vmla" => 0x0e00_0a00,
                "vmls" => 0x0e00_0a40,
                "vnmls" => 0x0e10_0a00,
                "vnmla" => 0x0e10_0a40,
                "vmul" => 0x0e20_0a00,
                "vnmul" => 0x0e20_0a40,
                "vadd" => 0x0e30_0a00,
                "vsub" => 0x0e30_0a40,
                _ => 0x0e80_0a00,
            };
            let [d, n, m] = ops[..] else { return Err(no()) };
            let ((double, d), (dn, n), (dm, m)) = (fp(d)?, fp(n)?, fp(m)?);
            if dn != double || dm != double {
                return Err(no());
            }
            sized(double)?;
            bits | wide(double) | vd(double, d) | vn(double, n) | vm(double, m)
        }
        "vabs" | "vneg" | "vsqrt" => {
            let bits = match base {
                "vabs" => 0x0eb0_0ac0,
                "vneg" => 0x0eb1_0a40,
                _ => 0x0eb1_0ac0,
            };
            let [d, m] = ops[..] else { return Err(no()) };
            let ((double, d), (dm, m)) = (fp(d)?, fp(m)?);
            if dm != double {
                return Err(no());
            }
            sized(double)?;
            bits | wide(double) | vd(double, d) | vm(double, m)
        }
        "vmov" => match ops[..] {
            [to, from] => match (fp_reg(to), fp_reg(from), reg(to), reg(from)) {
                (Some((double, d)), Some((dm, m)), ..) if double == dm => {
                    sized(double)?;
                    0x0eb0_0a40 | wide(double) | vd(double, d) | vm(double, m)
                }
                (Some((double, d)), None, _, None) if from.starts_with('#') => {
                    sized(double)?;
                    let imm = fp_immediate(double, from)?;
                    0x0eb0_0a00 | wide(double) | vd(double, d) | (imm >> 4) << 16 | imm & 15
                }
                (Some((false, single)), None, _, Some(rt)) => 0x0e00_0a10 | vn(false, single) | rt << 12,
                (None, Some((false, single)), Some(rt), _) => 0x0e10_0a10 | vn(false, single) | rt << 12,
                _ => return Err(no()),
            },
            [a, b, c] => match (fp_reg(a), fp_reg(c)) {
                (Some((true, d)), None) => 0x0c40_0b10 | r(c)? << 16 | r(b)? << 12 | vm(true, d),
                (None, Some((true, d))) => 0x0c50_0b10 | r(b)? << 16 | r(a)? << 12 | vm(true, d),
                _ => return Err(no()),
            },
            _ => return Err(no()),
        },
        "vcmp" | "vcmpe" => {
            let [d, m] = ops[..] else { return Err(no()) };
            let (double, d) = fp(d)?;
            sized(double)?;
            let with = if let Some(zero) = m.strip_prefix('#') {
                if !zero.trim().parse::<f64>().is_ok_and(|zero| zero.to_bits() == 0) {
                    return Err(bad(m));
                }
                0x0001_0000
            } else {
                let (dm, m) = fp(m)?;
                if dm != double {
                    return Err(no());
                }
                vm(double, m)
            };
            0x0eb4_0a40 | u32::from(base == "vcmpe") << 7 | wide(double) | vd(double, d) | with
        }
        "vcvt" | "vcvtr" => {
            let [d, m] = ops[..] else { return Err(no()) };
            let ((dd, d), (dm, m)) = (fp(d)?, fp(m)?);
            let round = base == "vcvtr";
            match kinds {
                "f64.f32" if dd && !dm && !round => 0x0eb7_0ac0 | vd(true, d) | vm(false, m),
                "f32.f64" if !dd && dm && !round => 0x0eb7_0bc0 | vd(false, d) | vm(true, m),
                // From a whole number in a single register.
                "f32.s32" | "f32.u32" | "f64.s32" | "f64.u32" if !dm && !round && dd == kinds.starts_with("f64") => {
                    0x0eb8_0a40 | u32::from(kinds.ends_with("s32")) << 7 | wide(dd) | vd(dd, d) | vm(false, m)
                }
                // To one: toward zero, or as the status register says.
                "s32.f32" | "u32.f32" | "s32.f64" | "u32.f64" if !dd && dm == kinds.ends_with("f64") => {
                    0x0ebc_0a40 | u32::from(kinds.starts_with('s')) << 16 | u32::from(!round) << 7 | wide(dm) | vd(false, d) | vm(dm, m)
                }
                _ => return Err(unknown()),
            }
        }
        "vmrs" => {
            let [rt, from] = ops[..] else { return Err(no()) };
            if !from.eq_ignore_ascii_case("fpscr") {
                return Err(bad(from));
            }
            let rt = if rt.eq_ignore_ascii_case("apsr_nzcv") { 15 } else { r(rt)? };
            0x0ef1_0a10 | rt << 12
        }
        "vmsr" => {
            let [to, rt] = ops[..] else { return Err(no()) };
            if !to.eq_ignore_ascii_case("fpscr") {
                return Err(bad(to));
            }
            0x0ee1_0a10 | r(rt)? << 12
        }
        "vldr" | "vstr" => {
            let [d, at @ ..] = &ops[..] else { return Err(no()) };
            let (double, d) = fp(d)?;
            sized(double)?;
            let a = address_of(at)?;
            let Off::Imm(offset) = a.offset else { return Err(no()) };
            if !a.pre || a.wback {
                return Err(no());
            }
            if offset % 4 != 0 {
                return Err(Error::Range(format!("the offset {offset} is no multiple of four")));
            }
            let words = within(offset.abs() / 4, 256)?;
            0x0d00_0a00 | u32::from(offset >= 0) << 23 | u32::from(base == "vldr") << 20 | a.rn << 16 | wide(double) | vd(double, d) | words
        }
        "vpush" | "vpop" => {
            let [list] = ops[..] else { return Err(no()) };
            let (double, first, count) = fp_list(list)?;
            let words = within(i64::from(count) * if double { 2 } else { 1 }, 256)?;
            (if base == "vpop" { 0x0cbd_0a00 } else { 0x0d2d_0a00 }) | wide(double) | vd(double, first) | words
        }
        _ => {
            // vldm and vstm: up from the base, or down before it with the base written back.
            let (load, down) = (base.starts_with("vld"), base.ends_with("db"));
            let [rn, list] = ops[..] else { return Err(no()) };
            let (rn, wback) = match rn.strip_suffix('!') {
                Some(rn) => (r(rn)?, true),
                None => (r(rn)?, false),
            };
            if down && !wback {
                return Err(no());
            }
            let (double, first, count) = fp_list(list)?;
            let words = within(i64::from(count) * if double { 2 } else { 1 }, 256)?;
            (if down { 0x0d00_0a00 } else { 0x0c80_0a00 })
                | u32::from(wback) << 21
                | u32::from(load) << 20
                | rn << 16
                | wide(double)
                | vd(double, first)
                | words
        }
    };
    Ok(name.cond.unwrap_or(14) << 28 | word)
}

// endregion

// region The printer

fn shift_name(shift: Shift) -> &'static str {
    match shift {
        Shift::Lsl => "lsl",
        Shift::Lsr => "lsr",
        Shift::Asr => "asr",
        Shift::Ror => "ror",
        Shift::Rrx => "rrx",
    }
}

/// `[rn, offset]` in the form the index and the write-back say.
fn memory(rn: &str, offset: Option<String>, index: bool, wback: bool) -> String {
    match (index, wback, offset) {
        (true, false, None) => format!("[{rn}]"),
        (true, false, Some(offset)) => format!("[{rn}, {offset}]"),
        (true, true, offset) => format!("[{rn}, {}]!", offset.as_deref().unwrap_or("#0")),
        (false, _, offset) => format!("[{rn}], {}", offset.as_deref().unwrap_or("#0")),
    }
}

fn offset_text(offset: Offset) -> Option<String> {
    let reg = |n: u8| REGISTERS[usize::from(n & 15)];
    match offset {
        Offset::Imm(0) => None,
        Offset::Imm(value) => Some(format!("#{value}")),
        Offset::Reg { rm, shift: 0 } => Some(reg(rm).to_owned()),
        Offset::Reg { rm, shift } => Some(format!("{}, lsl #{shift}", reg(rm))),
        Offset::Shifted { rm, shift, amount, subtract } => {
            let sign = if subtract { "-" } else { "" };
            Some(match shift {
                Shift::Lsl if amount == 0 => format!("{sign}{}", reg(rm)),
                Shift::Rrx => format!("{sign}{}, rrx", reg(rm)),
                _ => format!("{sign}{}, {} #{amount}", reg(rm), shift_name(shift)),
            })
        }
    }
}

fn fp_text(fp: Fp, raw: u32, c: &str) -> Option<String> {
    let reg = |n: u8| REGISTERS[usize::from(n & 15)];
    let f = |double: bool, n: u8| format!("{}{n}", if double { 'd' } else { 's' });
    let size = |double: bool| if double { "f64" } else { "f32" };
    let whole = |signed: bool| if signed { "s32" } else { "u32" };
    Some(match fp {
        Fp::Arith { double, d, n, m, .. } | Fp::Accumulate { double, d, n, m, .. } => {
            format!("{}{c}.{} {}, {}, {}", fp.name(), size(double), f(double, d), f(double, n), f(double, m))
        }
        Fp::Unary { double, d, m, .. } => format!("{}{c}.{} {}, {}", fp.name(), size(double), f(double, d), f(double, m)),
        Fp::Constant { double, d, bits } => {
            let value = if double { format!("{:?}", f64::from_bits(bits)) } else { format!("{:?}", f32::from_bits(bits as u32)) };
            format!("vmov{c}.{} {}, #{value}", size(double), f(double, d))
        }
        Fp::Compare { double, d, m } => {
            let e = if raw & 0x80 != 0 { "e" } else { "" };
            format!("vcmp{e}{c}.{} {}, {}", size(double), f(double, d), m.map_or_else(|| "#0".to_owned(), |m| f(double, m)))
        }
        Fp::Width { to_double: true, d, m } => format!("vcvt{c}.f64.f32 d{d}, s{m}"),
        Fp::Width { d, m, .. } => format!("vcvt{c}.f32.f64 s{d}, d{m}"),
        Fp::FromInt { double, signed, d, m } => format!("vcvt{c}.{}.{} {}, s{m}", size(double), whole(signed), f(double, d)),
        Fp::ToInt { double, signed, toward_zero, d, m } => {
            format!("vcvt{}{c}.{}.{} s{d}, {}", if toward_zero { "" } else { "r" }, whole(signed), size(double), f(double, m))
        }
        Fp::Core { to_core: true, s, rt } => format!("vmov{c} {}, s{s}", reg(rt)),
        Fp::Core { s, rt, .. } => format!("vmov{c} s{s}, {}", reg(rt)),
        Fp::CorePair { to_core: true, d, rt, rt2 } => format!("vmov{c} {}, {}, d{d}", reg(rt), reg(rt2)),
        Fp::CorePair { d, rt, rt2, .. } => format!("vmov{c} d{d}, {}, {}", reg(rt), reg(rt2)),
        Fp::Status { to_core: true, rt } => format!("vmrs{c} {}, fpscr", if rt == 15 { "apsr_nzcv" } else { reg(rt) }),
        Fp::Status { rt, .. } => format!("vmsr{c} fpscr, {}", reg(rt)),
        Fp::Mem { load, double, d, rn, offset } => {
            let at = memory(reg(rn), (offset != 0).then(|| format!("#{offset}")), true, false);
            format!("{}{c} {}, {at}", if load { "vldr" } else { "vstr" }, f(double, d))
        }
        Fp::Multiple { load, double, d, count, rn, wback, before } => {
            if u32::from(d) + u32::from(count) > 32 {
                return None;
            }
            let list = if count == 1 { f(double, d) } else { format!("{}-{}", f(double, d), f(double, d + count - 1)) };
            let name = format!("{}{}", if load { "vldm" } else { "vstm" }, if before { "db" } else { "ia" });
            format!("{name}{c} {}{}, {{{list}}}", reg(rn), if wback { "!" } else { "" })
        }
    })
}

/// A decoded instruction as a line that assembles to the same operation, in the state it was
/// decoded in. `None` for what the decoder has no operation for, and for what the assembler of
/// the state does not write.
pub(crate) fn print(d: &Decoded, thumb: bool) -> Option<String> {
    let reg = |n: u8| REGISTERS[usize::from(n & 15)];
    let c = d.cond.map_or("", |cond| CONDITIONS[usize::from(cond.min(14))]);
    let raw = d.raw;
    let flags = |s: bool| if s { "s" } else { "" };
    Some(match d.op {
        Op::Alu { op: Alu::Orn, .. }
        | Op::It { .. }
        | Op::CompareBranch { .. }
        | Op::Nop
        | Op::Unsupported
        | Op::Multiple { list: 0, .. } => return None,
        // A move of a shifted register is the shift's own instruction.
        Op::Alu { op: Alu::Mov, s, rd, src: Source::Reg { rm, shift: Shift::Rrx, .. }, .. } => {
            format!("rrx{}{c} {}, {}", flags(s), reg(rd), reg(rm))
        }
        Op::Alu { op: Alu::Mov, s, rd, src: Source::Reg { rm, shift, amount }, .. } if (shift, amount) != (Shift::Lsl, 0) => {
            format!("{}{}{c} {}, {}, #{amount}", shift_name(shift), flags(s), reg(rd), reg(rm))
        }
        Op::Alu { op: Alu::Mov, s, rd, src: Source::RegReg { rm, shift, rs }, .. } => {
            format!("{}{}{c} {}, {}, {}", shift_name(shift), flags(s), reg(rd), reg(rm), reg(rs))
        }
        Op::Alu { op, s, rd, rn, src } => {
            let mut out = format!("{}{}{c} ", op.name(), flags(s && !op.compares()));
            if !op.compares() {
                let _ = write!(out, "{}, ", reg(rd));
            }
            if !op.unary() {
                let _ = write!(out, "{}, ", reg(rn));
            }
            let _ = match src {
                // A constant the word holds in another way than the least rotation says how.
                Source::Imm { .. } if !thumb && rotated(imm_value(raw)) != Some(raw & 0xfff) => {
                    write!(out, "#{}, #{}", raw & 0xff, 2 * ((raw >> 8) & 15))
                }
                Source::Imm { value, .. } => write!(out, "#{value:#x}"),
                Source::Reg { rm, shift: Shift::Lsl, amount: 0 } => write!(out, "{}", reg(rm)),
                Source::Reg { rm, shift: Shift::Rrx, .. } => write!(out, "{}, rrx", reg(rm)),
                Source::Reg { rm, shift, amount } => write!(out, "{}, {} #{amount}", reg(rm), shift_name(shift)),
                Source::RegReg { rm, shift, rs } => write!(out, "{}, {} {}", reg(rm), shift_name(shift), reg(rs)),
            };
            out
        }
        Op::MovWide { rd, imm, top } => format!("{}{c} {}, #{imm:#x}", if top { "movt" } else { "movw" }, reg(rd)),
        Op::Mul { s, rd, rn, rm, acc: None, .. } => format!("mul{}{c} {}, {}, {}", flags(s), reg(rd), reg(rn), reg(rm)),
        Op::Mul { s, rd, rn, rm, acc: Some(ra), subtract } => {
            format!("{}{}{c} {}, {}, {}, {}", if subtract { "mls" } else { "mla" }, flags(s), reg(rd), reg(rn), reg(rm), reg(ra))
        }
        Op::LongMul { signed, accumulate, lo, hi, rn, rm } => {
            let name = match (signed, accumulate) {
                (false, false) => "umull",
                (false, true) => "umlal",
                (true, false) => "smull",
                (true, true) => "smlal",
            };
            format!("{name}{c} {}, {}, {}, {}", reg(lo), reg(hi), reg(rn), reg(rm))
        }
        Op::Div { signed, rd, rn, rm } => format!("{}{c} {}, {}, {}", if signed { "sdiv" } else { "udiv" }, reg(rd), reg(rn), reg(rm)),
        Op::Extend { signed, bits, rd, rm, rotate } => {
            let name = format!("{}xt{}", if signed { 's' } else { 'u' }, if bits == 8 { 'b' } else { 'h' });
            let rotation = if rotate == 0 { String::new() } else { format!(", ror #{rotate}") };
            format!("{name}{c} {}, {}{rotation}", reg(rd), reg(rm))
        }
        Op::HighMul { rd, rn, rm, round } => format!("smmul{}{c} {}, {}, {}", if round { "r" } else { "" }, reg(rd), reg(rn), reg(rm)),
        Op::Fp(fp) if !thumb => return fp_text(fp, raw, c),
        Op::Fp(_) => return None,
        Op::Bits { kind, rd, rm } => format!("{}{c} {}, {}", kind.name(), reg(rd), reg(rm)),
        Op::Field { lsb, width, .. } if u32::from(lsb) + u32::from(width) > 32 => return None,
        Op::Field { signed, rd, rn, lsb, width } => {
            format!("{}{c} {}, {}, #{lsb}, #{width}", if signed { "sbfx" } else { "ubfx" }, reg(rd), reg(rn))
        }
        Op::Insert { rd, rn: Some(rn), lsb, width } => format!("bfi{c} {}, {}, #{lsb}, #{width}", reg(rd), reg(rn)),
        Op::Insert { rd, rn: None, lsb, width } => format!("bfc{c} {}, #{lsb}, #{width}", reg(rd)),
        // The load of an exclusive pair is a load to the decoder; the word says which it was.
        Op::Mem { rt, rn, .. } if !thumb && raw & 0x0ff0_0fff == 0x0190_0f9f => format!("ldrex{c} {}, [{}]", reg(rt), reg(rn)),
        Op::Mem { load, bits, signed, rt, rn, offset, index, wback } => {
            let size = match bits {
                8 => "b",
                16 => "h",
                _ => "",
            };
            let name = format!("{}{}{size}", if load { "ldr" } else { "str" }, flags(signed));
            format!("{name}{c} {}, {}", reg(rt), memory(reg(rn), offset_text(offset), index, wback))
        }
        Op::Dual { load, rt, rt2, rn, offset, index, wback } => {
            let at = memory(reg(rn), offset_text(Offset::Imm(offset)), index, wback);
            format!("{}{c} {}, {}, {at}", if load { "ldrd" } else { "strd" }, reg(rt), reg(rt2))
        }
        Op::Multiple { load, rn, list, wback, before, swapped } => {
            let list = (0..16u8).filter(|n| list & (1 << n) != 0).map(reg).collect::<Vec<_>>().join(", ");
            if thumb && rn == SP && wback && load != before {
                format!("{} {{{list}}}", if load { "pop" } else { "push" })
            } else {
                let way = match (before, swapped) {
                    (false, false) => "ia",
                    (true, false) => "db",
                    (true, true) => "ib",
                    (false, true) => "da",
                };
                format!("{}{way}{c} {}{}, {{{list}}}", if load { "ldm" } else { "stm" }, reg(rn), if wback { "!" } else { "" })
            }
        }
        // A branch carries its own condition.
        Op::Branch { cond, target } => format!("b{} {target:#x}", cond.map_or("", |cond| CONDITIONS[usize::from(cond.min(14))])),
        Op::Call { target, arm: false } => format!("bl{c} {target:#x}"),
        // The pair of halves with a low bit set is no instruction.
        Op::Call { .. } if thumb && raw & 1 != 0 => return None,
        Op::Call { target, .. } => format!("blx {target:#x}"),
        Op::BranchReg { rm, link } => format!("{}{c} {}", if link { "blx" } else { "bx" }, reg(rm)),
        Op::Adr { rd, target } => format!("adr{c} {}, {target:#x}", reg(rd)),
        Op::Saturate { signed, rd, rn, bits, shift, amount } => {
            let shift = if amount == 0 { String::new() } else { format!(", {} #{amount}", shift_name(shift)) };
            format!("{}{c} {}, #{bits}, {}{shift}", if signed { "ssat" } else { "usat" }, reg(rd), reg(rn))
        }
        Op::SatArith { subtract, double, rd, rm, rn } => {
            let name = format!("q{}{}", if double { "d" } else { "" }, if subtract { "sub" } else { "add" });
            format!("{name}{c} {}, {}, {}", reg(rd), reg(rm), reg(rn))
        }
        Op::StoreExclusive { offset, .. } if offset != 0 => return None,
        Op::StoreExclusive { rd, rt, rn, .. } => format!("strex{c} {}, {}, [{}]", reg(rd), reg(rt), reg(rn)),
        Op::Status { rd } => format!("mrs{c} {}, cpsr", reg(rd)),
        Op::Svc(number) if thumb => format!("svc #{number}"),
        Op::Svc(_) => format!("svc{c} #{:#x}", raw & 0x00ff_ffff),
        Op::Bkpt(number) => format!("bkpt #{number}"),
        Op::Trap if thumb => format!("udf #{}", raw & 0xff),
        // `bkpt` and `udf`, which the decoder reads as one stop: neither has a condition.
        Op::Trap if raw >> 28 != 14 => return None,
        Op::Trap => {
            let number = (raw >> 4) & 0xfff0 | raw & 15;
            format!("{} #{number:#x}", if raw & 0x0ff0_00f0 == 0x0120_0070 { "bkpt" } else { "udf" })
        }
    })
}

/// The constant the low twelve bits of a data-processing word hold.
fn imm_value(raw: u32) -> u32 {
    (raw & 0xff).rotate_right(2 * ((raw >> 8) & 15))
}

/// The ARM word `word` at `address` as a line of this assembler's, by what `ra-asm-arm64`
/// decodes it as: `adds r0, r1, r2, lsl #3`, `ldmia sp!, {r4, pc}`, `bne 0x8010`. Assembling the
/// line at the address gives a word the decoder reads as the same operation; it is the same
/// word unless `word` has bits set that the operation does not read. `None` for a word the
/// decoder has no operation for, and for the hint `nop`.
pub fn arm_text(word: u32, address: u64) -> Option<String> {
    print(&ra_asm_arm64::arm::decode(word, address), false)
}

// endregion

/// The word of one line at `address` in the state `arm` says. Thumb's pair of halves is the
/// first above the second.
pub(crate) fn encode_one(arm: Arm, line: &str, address: u64) -> Result<(u32, Option<Fixup>), Error> {
    if arm.thumb { thumb::encode(line, Some(address)).map(|(raw, _, fixup)| (raw, fixup)) } else { encode(line, Some(address)) }
}

// region The source text

/// The line without its comment: `@`, `;` or `//` outside a string starts one.
fn without_comment(line: &str) -> &str {
    let (mut quoted, mut escaped) = (false, false);
    for (at, c) in line.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
        } else if c == '"' {
            quoted = true;
        } else if c == ';' || c == '@' || line[at..].starts_with("//") {
            return &line[..at];
        }
    }
    line
}

/// An instruction that waits for the layout: the label put before it, and what it names.
struct Wait {
    line: usize,
    label: String,
    fixup: Fixup,
}

/// The constants a section's `ldr rd, =value` lines wait to have written, each with its label.
struct Pool {
    section: String,
    entries: Vec<(Expr, String)>,
}

/// The source as it is rewritten for the generic assembler: each instruction as the data of
/// its encoding, with a label before it when the encoding waits for an address.
struct Front {
    thumb: bool,
    out: String,
    /// The source line each line of `out` came from.
    lines: Vec<usize>,
    waits: Vec<Wait>,
    pools: Vec<Pool>,
    section: String,
    made: usize,
}

impl Front {
    fn push(&mut self, line: usize, text: &str) {
        self.out.push_str(text);
        self.out.push('\n');
        self.lines.push(line);
    }

    /// A label no source has: `$` is in no name a line starts with.
    fn label(&mut self) -> String {
        self.made += 1;
        format!(".L$arm{}", self.made)
    }

    /// `ldr rd, =value` as the line that does it: a `mov` or a `mvn` when ARM code can hold the
    /// number in one, else a load of a word of the section's pool.
    fn literal(&mut self, line: &str) -> Result<Option<String>, Error> {
        let (mnemonic, rest) = text::mnemonic(line);
        let [rd, value] = split(rest)[..] else { return Ok(None) };
        let Some(value) = value.strip_prefix('=') else { return Ok(None) };
        let lower = mnemonic.to_ascii_lowercase();
        if !matches!(name(&lower, &[("ldr", false)]), Some(Name { base: "ldr", .. })) {
            return Err(bad(rest));
        }
        let cond = &lower[3..];
        let mut expr = text::expr(value).ok_or_else(|| bad(value))?;
        if let Expr::Num(number) = expr {
            let number = word_of(number)?;
            if !self.thumb && rotated(number).is_some() {
                return Ok(Some(format!("mov{cond} {rd}, #{number:#x}")));
            }
            if !self.thumb && rotated(!number).is_some() {
                return Ok(Some(format!("mvn{cond} {rd}, #{:#x}", !number)));
            }
            expr = Expr::Num(i64::from(number));
        }
        let at = self.pools.iter().position(|pool| pool.section == self.section).unwrap_or_else(|| {
            self.pools.push(Pool { section: self.section.clone(), entries: Vec::new() });
            self.pools.len() - 1
        });
        let held = self.pools[at].entries.iter().find(|(held, _)| *held == expr).map(|(_, label)| label.clone());
        let label = held.unwrap_or_else(|| {
            let label = self.label();
            self.pools[at].entries.push((expr, label.clone()));
            label
        });
        Ok(Some(format!("{lower} {rd}, {label}")))
    }

    /// Writes the constants the current section waits for, at a multiple of four.
    fn pool(&mut self, line: usize) {
        let Some(at) = self.pools.iter().position(|pool| pool.section == self.section) else { return };
        let entries = std::mem::take(&mut self.pools[at].entries);
        if entries.is_empty() {
            return;
        }
        self.push(line, ".balign 4");
        for (expr, label) in entries {
            let value = match expr {
                Expr::Num(number) => format!("{number:#x}"),
                Expr::Sym { name, addend: 0 } => name,
                Expr::Sym { name, addend } if addend < 0 => format!("{name}-{:#x}", addend.unsigned_abs()),
                Expr::Sym { name, addend } => format!("{name}+{addend:#x}"),
            };
            self.push(line, &format!("{label}: .word {value}"));
        }
    }

    fn line(&mut self, number: usize, line: &str) -> Result<(), Error> {
        let line = without_comment(line).trim();
        let mut rest = line;
        while let Some((head, tail)) = rest.split_once(':') {
            if !text::is_name(head.trim()) {
                break;
            }
            rest = tail.trim();
        }
        let labels = &line[..line.len() - rest.len()];
        if rest.is_empty() {
            self.push(number, line);
            return Ok(());
        }
        if rest.starts_with('.') {
            let (name, operands) = text::mnemonic(rest);
            match name {
                ".arm" | ".thumb" | ".code" => {
                    self.thumb = match (name, operands) {
                        (".arm", "") | (".code", "32") => false,
                        (".thumb", "") | (".code", "16") => true,
                        _ => return Err(Error::Directive(rest.to_owned())),
                    };
                    self.push(number, &format!("{labels} .balign {}", if self.thumb { 2 } else { 4 }));
                }
                ".syntax" if operands == "unified" => self.push(number, labels),
                ".syntax" => return Err(Error::Directive(rest.to_owned())),
                ".pool" | ".ltorg" => {
                    self.push(number, labels);
                    self.pool(number);
                }
                _ => {
                    match name {
                        ".text" | ".data" | ".rodata" | ".bss" => name.clone_into(&mut self.section),
                        ".section" => {
                            if let Some(named) = text::operands(operands).first() {
                                (*named).clone_into(&mut self.section);
                            }
                        }
                        _ => {}
                    }
                    self.push(number, line);
                }
            }
            return Ok(());
        }
        let literal = self.literal(rest)?;
        let instruction = literal.as_deref().unwrap_or(rest);
        let (data, fixup) = if self.thumb {
            match thumb::encode(instruction, None)? {
                (raw, 4, fixup) => (format!(".half {:#x}, {:#x}", raw >> 16, raw & 0xffff), fixup),
                (raw, _, fixup) => (format!(".half {raw:#x}"), fixup),
            }
        } else {
            let (word, fixup) = encode(instruction, None)?;
            (format!(".word {word:#x}"), fixup)
        };
        match fixup {
            Some(fixup) => {
                let label = self.label();
                self.push(number, &format!("{labels} {label}: {data}"));
                self.waits.push(Wait { line: number, label, fixup });
            }
            None => self.push(number, &format!("{labels} {data}")),
        }
        Ok(())
    }
}

/// Assembles a source text of ARM and Thumb code, which starts in the state `arm` says.
///
/// The generic assembler lays the text out; this front gives it each instruction as the data of
/// its encoding, so that `.arm` and `.thumb` may change the width between lines. Beside the
/// generic directives it reads:
///
/// - `.arm` (or `.code 32`) and `.thumb` (or `.code 16`), which change the state and pad to a
///   multiple of four or of two;
/// - `.syntax unified`, which is the only syntax;
/// - `ldr rd, =value`, which in ARM code is a `mov` or a `mvn` when one holds the number, and
///   else a load of a word of the section's literal pool;
/// - `.pool` (or `.ltorg`), which writes the pool's words there, at a multiple of four. What a
///   section still waits for at the end of the text is written at the section's end.
///
/// A branch, an `adr` or a literal load that names a label of its own section is filled in; one
/// that names any other symbol is left as a relocation.
pub(crate) fn source(arm: Arm, text: &str) -> Result<Object, SourceError> {
    let mut front = Front {
        thumb: arm.thumb,
        out: String::new(),
        lines: Vec::new(),
        waits: Vec::new(),
        pools: Vec::new(),
        section: ".text".to_owned(),
        made: 0,
    };
    let mut last = 1;
    for (at, line) in text.lines().enumerate() {
        last = at + 1;
        front.line(last, line).map_err(|error| SourceError { line: last, error })?;
    }
    for at in 0..front.pools.len() {
        if !front.pools[at].entries.is_empty() {
            let section = front.pools[at].section.clone();
            front.push(last, &format!(".section {section}"));
            front.section = section;
            front.pool(last);
        }
    }
    let mut object = crate::source::assemble_source(Cpu::Arm(arm), &front.out).map_err(|SourceError { line, error }| SourceError {
        line: front.lines.get(line.wrapping_sub(1)).copied().unwrap_or(last),
        error,
    })?;

    let places: HashMap<&str, (usize, u64)> =
        object.symbols.iter().map(|symbol| (symbol.name.as_str(), (symbol.section, symbol.offset))).collect();
    for Wait { line, label, fixup } in front.waits {
        let (section, offset) = places[label.as_str()];
        let thumb = matches!(
            fixup.kind,
            RelocKind::ThumbBranch8 | RelocKind::ThumbBranch11 | RelocKind::ThumbCall22 | RelocKind::ThumbBlx22 | RelocKind::ThumbPc8
        );
        let width = if thumb { 2 } else { 4 };
        if offset % width != 0 {
            let error = Error::Range(format!("an instruction at the offset {offset:#x}, which is no multiple of {width}"));
            return Err(SourceError { line, error });
        }
        // A number is an offset in the section; a label of the section is too.
        let value = if fixup.symbol.is_empty() {
            Some(fixup.addend as u64)
        } else {
            places.get(fixup.symbol.as_str()).filter(|place| place.0 == section).map(|place| place.1.wrapping_add_signed(fixup.addend))
        };
        let section = &mut object.sections[section];
        match value {
            Some(value) => {
                let place = &mut section.bytes[offset as usize..][..fixup.kind.size()];
                let word = place.iter().rev().fold(0, |word, &byte| word << 8 | u32::from(byte));
                let word = fixup.kind.apply(word, offset, value).map_err(|error| SourceError { line, error })?;
                for (n, byte) in place.iter_mut().enumerate() {
                    *byte = (word >> (8 * n)) as u8;
                }
            }
            None => section.relocs.push(Reloc { offset, kind: fixup.kind, symbol: fixup.symbol, addend: fixup.addend }),
        }
    }
    for section in &mut object.sections {
        section.relocs.sort_by_key(|reloc| reloc.offset);
    }
    object.symbols.retain(|symbol| !symbol.name.starts_with(".L$arm"));
    Ok(object)
}

// endregion
