//! 32-bit ARM in Thumb state: the Thumb of `ARMv4T`, the halfwords `ra-asm-arm64`'s Thumb decoder
//! reads, written from their text; with them the halfwords `ARMv5T` and `ARMv6` added to the same
//! set (`bkpt`, `blx`, the extensions and the byte reversals). The two-word instructions of
//! Thumb-2 are not written, and so neither are `cbz` and `it`.
//!
//! The syntax is the unified one, in which the `s` says that the flags are set: `movs r0, #1`,
//! `adds r0, r1, r2`, `lsls r0, r1, #2` are the halfwords that set them, and `mov r8, r0`,
//! `add r0, r8`, `add sp, #8` the ones that do not. Thumb has each operation in one of the two
//! forms only. `bl` is its pair of halves, which reaches four megabytes either way; `nop` is
//! `mov r8, r8`.

use ra_asm_arm64::thumb::decode_raw;

use crate::Error;
use crate::arm::{self, Off, bad, number, r, reg, within};
use crate::reloc::{Fixup, RelocKind};
use crate::text;

/// The mnemonics without `s` and condition, and whether each has a form that sets the flags.
const BASES: &[(&str, bool)] = &[
    ("mov", true),
    ("add", true),
    ("sub", true),
    ("adc", true),
    ("sbc", true),
    ("and", true),
    ("eor", true),
    ("orr", true),
    ("bic", true),
    ("mvn", true),
    ("lsl", true),
    ("lsr", true),
    ("asr", true),
    ("ror", true),
    ("mul", true),
    ("rsb", true),
    ("neg", true),
    ("cmp", false),
    ("cmn", false),
    ("tst", false),
    ("ldr", false),
    ("ldrb", false),
    ("ldrh", false),
    ("ldrsb", false),
    ("ldrsh", false),
    ("str", false),
    ("strb", false),
    ("strh", false),
    ("push", false),
    ("pop", false),
    ("ldm", false),
    ("ldmia", false),
    ("stm", false),
    ("stmia", false),
    ("b", false),
    ("bl", false),
    ("bx", false),
    ("blx", false),
    ("svc", false),
    ("swi", false),
    ("bkpt", false),
    ("udf", false),
    ("adr", false),
    ("nop", false),
    ("sxtb", false),
    ("sxth", false),
    ("uxtb", false),
    ("uxth", false),
    ("rev", false),
    ("rev16", false),
    ("revsh", false),
];

/// A register most halfwords have three bits for: `r0` to `r7`.
fn low(text: &str) -> Result<u32, Error> {
    low_number(r(text)?)
}

fn low_number(n: u32) -> Result<u32, Error> {
    if n < 8 { Ok(n) } else { Err(Error::Operands(format!("r{n} is not one of r0 to r7, which the instruction takes"))) }
}

/// `value` in units of `unit`, below `limit` of them.
fn scaled(value: i64, unit: i64, limit: i64) -> Result<u32, Error> {
    if value % unit != 0 {
        return Err(Error::Range(format!("{value} is no multiple of {unit}")));
    }
    within(value / unit, limit)
}

/// The two or three operands of an operation whose target may be its first source.
fn three<'a>(ops: &[&'a str], rest: &str) -> Result<(&'a str, &'a str, &'a str), Error> {
    match *ops {
        [rd, src] => Ok((rd, rd, src)),
        [rd, rn, src] => Ok((rd, rn, src)),
        _ => Err(bad(rest)),
    }
}

/// The encoding of one line of Thumb code at `address`, its length in bytes, and the symbol it
/// names when it names one. The pair of halves of `bl` is the first above the second.
pub(crate) fn encode(line: &str, address: Option<u64>) -> Result<(u32, usize, Option<Fixup>), Error> {
    let (mnemonic, rest) = text::mnemonic(line);
    let mnemonic = mnemonic.to_ascii_lowercase();
    let Some(name) = arm::name(&mnemonic, BASES) else { return Err(Error::Mnemonic(mnemonic)) };
    let base = name.base;
    // A branch alone has its own condition.
    if name.cond.is_some() && base != "b" {
        return Err(Error::Mnemonic(mnemonic));
    }
    let ops = arm::split(rest);
    let no = || bad(rest);
    let one = |done: (u32, Option<Fixup>)| (done.0, 2, done.1);
    // The two halves as the bytes lie, filled in, then the first above the second.
    let pair = |kind: RelocKind, second: u32, to: &str| {
        arm::target(kind, 0xf000 | second << 16, address, arm::place(to)?).map(|(word, fixup)| (word.rotate_left(16), 4, fixup))
    };
    let two = |bits: u32| {
        let [rd, rm] = ops[..] else { return Err(no()) };
        Ok(bits | low(rm)? << 3 | low(rd)?)
    };
    let word = match (base, name.s) {
        ("mov", true) => match ops[..] {
            [rd, value] if value.starts_with('#') => 0x2000 | low(rd)? << 8 | within(number(value)?, 256)?,
            [rd, rm] => low(rm)? << 3 | low(rd)?,
            _ => return Err(no()),
        },
        ("mov", false) => {
            let [rd, rm] = ops[..] else { return Err(no()) };
            if rm.starts_with('#') {
                return Err(Error::Operands("a move of a constant sets the flags in Thumb: `movs`".to_owned()));
            }
            let (rd, rm) = (r(rd)?, r(rm)?);
            0x4600 | (rd >> 3) << 7 | rm << 3 | rd & 7
        }
        ("add" | "sub", true) => {
            let sub = u32::from(base == "sub");
            let (rd, rn, src) = three(&ops, rest)?;
            let (rd, rn) = (low(rd)?, low(rn)?);
            if src.starts_with('#') {
                let value = number(src)?;
                // Three bits with two registers, or eight with one.
                if ops.len() == 3 && (0..8).contains(&value) {
                    0x1c00 | sub << 9 | (value as u32) << 6 | rn << 3 | rd
                } else if rd == rn {
                    0x3000 | sub << 11 | rd << 8 | within(value, 256)?
                } else {
                    return Err(Error::Range(format!("{value} is not from 0 to 7")));
                }
            } else {
                0x1800 | sub << 9 | low(src)? << 6 | rn << 3 | rd
            }
        }
        ("add", false) => {
            let (rd, rn, src) = three(&ops, rest)?;
            let (rd, rn) = (r(rd)?, r(rn)?);
            if src.starts_with('#') {
                let value = number(src)?;
                match (rd, rn) {
                    (13, 13) => 0xb000 | scaled(value, 4, 128)?,
                    (_, 13) => 0xa800 | low_number(rd)? << 8 | scaled(value, 4, 256)?,
                    (_, 15) => 0xa000 | low_number(rd)? << 8 | scaled(value, 4, 256)?,
                    _ => return Err(Error::Operands("a sum with a constant sets the flags in Thumb: `adds`".to_owned())),
                }
            } else {
                // The target is one of the two sources.
                let rm = r(src)?;
                let rm = if rd == rn {
                    rm
                } else if rd == rm {
                    rn
                } else {
                    return Err(Error::Operands("a sum of three registers sets the flags in Thumb: `adds`".to_owned()));
                };
                0x4400 | (rd >> 3) << 7 | rm << 3 | rd & 7
            }
        }
        ("sub", false) => {
            let (rd, rn, src) = three(&ops, rest)?;
            if (r(rd)?, r(rn)?) != (13, 13) {
                return Err(Error::Operands("a difference sets the flags in Thumb, but of the stack pointer: `subs`".to_owned()));
            }
            0xb080 | scaled(number(src)?, 4, 128)?
        }
        ("and" | "eor" | "adc" | "sbc" | "orr" | "bic", true) => {
            let op = match base {
                "and" => 0,
                "eor" => 1,
                "adc" => 5,
                "sbc" => 6,
                "orr" => 12,
                _ => 14,
            };
            let (rdn, rm) = match ops[..] {
                [rdn, rm] => (rdn, rm),
                [rd, rn, rm] if reg(rd) == reg(rn) => (rd, rm),
                // Either way round, where the order is nothing to the operation.
                [rd, rn, rm] if reg(rd) == reg(rm) && !matches!(base, "sbc" | "bic") => (rd, rn),
                _ => return Err(no()),
            };
            0x4000 | op << 6 | low(rm)? << 3 | low(rdn)?
        }
        ("mvn", true) => two(0x43c0)?,
        ("neg", true) => two(0x4240)?,
        ("rsb", true) => {
            let [rd, rn, zero] = ops[..] else { return Err(no()) };
            if number(zero)? != 0 {
                return Err(Error::Range("Thumb takes a register from nothing else than zero".to_owned()));
            }
            0x4240 | low(rn)? << 3 | low(rd)?
        }
        ("mul", true) => {
            let (rd, rn, rm) = three(&ops, rest)?;
            let (rd, rn, rm) = (low(rd)?, low(rn)?, low(rm)?);
            let other = if rd == rm {
                rn
            } else if rd == rn {
                rm
            } else {
                return Err(no());
            };
            0x4340 | other << 3 | rd
        }
        ("lsl" | "lsr" | "asr" | "ror", true) => {
            let (rd, rm, by) = three(&ops, rest)?;
            let (rd, rm) = (low(rd)?, low(rm)?);
            let kind = match base {
                "lsl" => 0,
                "lsr" => 1,
                "asr" => 2,
                _ => 3,
            };
            if by.starts_with('#') && kind < 3 {
                // A right shift by thirty-two is the count zero.
                let count = number(by)?;
                let fits = if kind == 0 { (0..32).contains(&count) } else { (1..=32).contains(&count) };
                if !fits {
                    return Err(Error::Range(format!("no shift is by {count}")));
                }
                kind << 11 | (count as u32 % 32) << 6 | rm << 3 | rd
            } else {
                if rd != rm {
                    return Err(no());
                }
                0x4000 | [2, 3, 4, 7][kind as usize] << 6 | low(by)? << 3 | rd
            }
        }
        ("tst", false) => two(0x4200)?,
        ("cmn", false) => two(0x42c0)?,
        ("cmp", false) => {
            let [rn, src] = ops[..] else { return Err(no()) };
            if src.starts_with('#') {
                0x2800 | low(rn)? << 8 | within(number(src)?, 256)?
            } else {
                let (rn, rm) = (r(rn)?, r(src)?);
                if rn < 8 && rm < 8 { 0x4280 | rm << 3 | rn } else { 0x4500 | (rn >> 3) << 7 | rm << 3 | rn & 7 }
            }
        }
        ("ldr" | "str" | "ldrb" | "strb" | "ldrh" | "strh" | "ldrsb" | "ldrsh", false) => {
            let [rt, at @ ..] = &ops[..] else { return Err(no()) };
            let rt = low(rt)?;
            if let [to] = at
                && !to.starts_with('[')
            {
                if base != "ldr" {
                    return Err(no());
                }
                return arm::target(RelocKind::ThumbPc8, 0x4800 | rt << 8, address, arm::place(to)?).map(one);
            }
            let a = arm::address_of(at)?;
            if !a.pre || a.wback {
                return Err(no());
            }
            match a.offset {
                Off::Reg { rm, subtract: false, shift: 0 } => {
                    let op = match base {
                        "str" => 0,
                        "strh" => 1,
                        "strb" => 2,
                        "ldrsb" => 3,
                        "ldr" => 4,
                        "ldrh" => 5,
                        "ldrb" => 6,
                        _ => 7,
                    };
                    0x5000 | op << 9 | low_number(rm)? << 6 | low_number(a.rn)? << 3 | rt
                }
                Off::Reg { .. } => return Err(no()),
                Off::Imm(value) => match (base, a.rn) {
                    ("ldr", 15) => 0x4800 | rt << 8 | scaled(value, 4, 256)?,
                    ("ldr", 13) => 0x9800 | rt << 8 | scaled(value, 4, 256)?,
                    ("str", 13) => 0x9000 | rt << 8 | scaled(value, 4, 256)?,
                    ("ldr", rn) => 0x6800 | scaled(value, 4, 32)? << 6 | low_number(rn)? << 3 | rt,
                    ("str", rn) => 0x6000 | scaled(value, 4, 32)? << 6 | low_number(rn)? << 3 | rt,
                    ("ldrb", rn) => 0x7800 | scaled(value, 1, 32)? << 6 | low_number(rn)? << 3 | rt,
                    ("strb", rn) => 0x7000 | scaled(value, 1, 32)? << 6 | low_number(rn)? << 3 | rt,
                    ("ldrh", rn) => 0x8800 | scaled(value, 2, 32)? << 6 | low_number(rn)? << 3 | rt,
                    ("strh", rn) => 0x8000 | scaled(value, 2, 32)? << 6 | low_number(rn)? << 3 | rt,
                    // The signed loads take a register for their offset.
                    _ => return Err(no()),
                },
            }
        }
        ("push" | "pop", false) => {
            let [list] = ops[..] else { return Err(no()) };
            let (list, user) = arm::reglist(list)?;
            // The low registers, and the one the return address is in or goes to.
            let extra = if base == "push" { 14 } else { 15 };
            if user || list == 0 || list & !(0xff | 1 << extra) != 0 {
                return Err(no());
            }
            (if base == "push" { 0xb400 } else { 0xbc00 }) | (list >> extra) << 8 | list & 0xff
        }
        ("ldm" | "ldmia" | "stm" | "stmia", false) => {
            let [rn, list] = ops[..] else { return Err(no()) };
            let (rn, wback) = match rn.strip_suffix('!') {
                Some(rn) => (low(rn)?, true),
                None => (low(rn)?, false),
            };
            let (list, user) = arm::reglist(list)?;
            if user || list == 0 || list > 0xff {
                return Err(no());
            }
            // The base is written back, but not over what a load has put in it.
            let load = base.starts_with('l');
            if wback != (!load || list & (1 << rn) == 0) {
                return Err(Error::Operands(format!("`{}` writes its base back unless it loads it: the `!` says which", ops[0])));
            }
            0xc000 | u32::from(load) << 11 | rn << 8 | list
        }
        ("b", false) => {
            let [to] = ops[..] else { return Err(no()) };
            let to = arm::place(to)?;
            return match name.cond {
                Some(cond) if cond < 14 => arm::target(RelocKind::ThumbBranch8, 0xd000 | cond << 8, address, to),
                _ => arm::target(RelocKind::ThumbBranch11, 0xe000, address, to),
            }
            .map(one);
        }
        ("bl", false) => {
            let [to] = ops[..] else { return Err(no()) };
            return pair(RelocKind::ThumbCall22, 0xf800, to);
        }
        ("blx", false) => {
            let [to] = ops[..] else { return Err(no()) };
            match reg(to) {
                Some(rm) => 0x4780 | rm << 3,
                None => return pair(RelocKind::ThumbBlx22, 0xe800, to),
            }
        }
        ("bx", false) => {
            let [rm] = ops[..] else { return Err(no()) };
            0x4700 | r(rm)? << 3
        }
        ("svc" | "swi" | "bkpt" | "udf", false) => {
            let [value] = ops[..] else { return Err(no()) };
            let bits = match base {
                "bkpt" => 0xbe00,
                "udf" => 0xde00,
                _ => 0xdf00,
            };
            bits | within(number(value)?, 256)?
        }
        ("adr", false) => {
            let [rd, to] = ops[..] else { return Err(no()) };
            return arm::target(RelocKind::ThumbPc8, 0xa000 | low(rd)? << 8, address, arm::place(to)?).map(one);
        }
        ("nop", false) => {
            if !ops.is_empty() {
                return Err(no());
            }
            0x46c0
        }
        ("sxth", false) => two(0xb200)?,
        ("sxtb", false) => two(0xb240)?,
        ("uxth", false) => two(0xb280)?,
        ("uxtb", false) => two(0xb2c0)?,
        ("rev", false) => two(0xba00)?,
        ("rev16", false) => two(0xba40)?,
        ("revsh", false) => two(0xbac0)?,
        // The operations Thumb has only in the form that sets the flags.
        _ => return Err(Error::Operands(format!("`{base}` sets the flags in Thumb: `{base}s`"))),
    };
    Ok((word, 2, None))
}

/// The Thumb instruction `raw` at `address` as a line of this assembler's, by what
/// `ra-asm-arm64` decodes it as: `adds r0, r1, #2`, `push {r4, lr}`, `bl 0x8000120`. `raw` is a
/// halfword, or the pair of halves of `bl` or `blx` with the first above the second. Assembling
/// the line at the address gives an encoding the decoder reads as the same operation. `None`
/// for what the decoder has no operation for, and for Thumb-2's own instructions.
pub fn thumb_text(raw: u32, address: u64) -> Option<String> {
    let decoded = decode_raw(raw, address, None)?;
    if decoded.len == 4 && raw & 0xf800_e800 != 0xf000_e800 {
        return None;
    }
    arm::print(&decoded, true)
}
