//! The arithmetic of a relocation: what is written into the bytes once a name has its address.
//!
//! In the formulas `S` is the address of the symbol, `A` what is added to it, `P` the address of
//! the patched bytes and `GP` the value of `_gp`. A record of the `RELA` form carries `A`; one of
//! the `REL` form keeps it in the bytes it patches.
//!
//! MIPS, of the processor's ABI supplement:
//!
//! - `R_MIPS_32`: the word is `S + A`.
//! - `R_MIPS_26`: the low 26 bits are `(S + A) >> 2`; the target has to be in the same 256 MB as
//!   the instruction after the jump.
//! - `R_MIPS_HI16` and `R_MIPS_LO16`: the two halves of `S + A`, the upper one made so that the
//!   lower one, which the processor sign-extends, adds up to it. In the `REL` form an upper half
//!   has only the top of `A`; the rest is in the next lower half for the same symbol, and one
//!   upper half may be followed by several lower ones that each add their own.
//! - `R_MIPS_GPREL16` and `R_MIPS_LITERAL`: the low half is `S + A - GP`; for a local symbol `A`
//!   counts from the object's own `gp`. `R_MIPS_GPREL32` is the same as a word.
//! - `R_MIPS_PC16`: the low half is `(S + A - P) >> 2`, a branch's distance in instructions.
//! - `R_MIPS_PC32`: the word is `S + A - P`.
//! - `R_MIPS_NONE` and `R_MIPS_JALR`, a hint, change nothing.
//!
//! `SuperH`: a compiler's code reaches every other name through a word in a literal pool, so two
//! kinds are all plain C leaves. The assembler writes part of `A` into the word as well, so both
//! the record's and the word's count.
//!
//! - `R_SH_DIR32`: the word is `S + A`.
//! - `R_SH_REL32`: the word is `S + A - P`.
//!
//! Code written by hand also names another section from an instruction, whose 16 bits hold a
//! distance. The processor counts it from four bytes past the instruction, and the record's `A`
//! is `-4` for that, as it is in the objects of other assemblers; a record without an `A` stands
//! for the same with the field's own content, scaled, added to the symbol. The numbers and this reading of the four
//! kinds are from memory of the processor's ELF supplement and are checked against no other
//! linker.
//!
//! - `R_SH_DIR8WPN`, of `bt` and `bf`: the low 8 bits are `(S + A - P) >> 1`, signed.
//! - `R_SH_IND12W`, of `bra` and `bsr`: the low 12 bits are `(S + A - P) >> 1`, signed.
//! - `R_SH_DIR8WPZ`, of a `mov.w` from the code: the low 8 bits are `(S + A - P) >> 1`, unsigned.
//! - `R_SH_DIR8WPL`, of a `mov.l` from the code and of `mova`: the low 8 bits are
//!   `(S + A - (P & ~3)) >> 2`, unsigned.
//! - `R_SH_NONE`, and the marks an assembler leaves for a linker that shortens code
//!   (`R_SH_SWITCH16` to `R_SH_LABEL`, 25 to 32), change nothing.

use crate::object::{Machine, Order, Reloc};

pub const R_MIPS_NONE: u8 = 0;
pub const R_MIPS_32: u8 = 2;
pub const R_MIPS_26: u8 = 4;
pub const R_MIPS_HI16: u8 = 5;
pub const R_MIPS_LO16: u8 = 6;
pub const R_MIPS_GPREL16: u8 = 7;
pub const R_MIPS_LITERAL: u8 = 8;
pub const R_MIPS_PC16: u8 = 10;
pub const R_MIPS_GPREL32: u8 = 12;
pub const R_MIPS_JALR: u8 = 37;
pub const R_MIPS_PC32: u8 = 248;

pub const R_SH_NONE: u8 = 0;
pub const R_SH_DIR32: u8 = 1;
pub const R_SH_REL32: u8 = 2;
pub const R_SH_DIR8WPN: u8 = 3;
pub const R_SH_IND12W: u8 = 4;
pub const R_SH_DIR8WPL: u8 = 5;
pub const R_SH_DIR8WPZ: u8 = 6;
/// The first and the last of the marks for a linker that shortens code.
pub const R_SH_SWITCH16: u8 = 25;
pub const R_SH_LABEL: u8 = 32;

/// What a relocation's symbol came to.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    /// `S`.
    pub address: u32,
    /// The symbol is the object's own.
    pub local: bool,
    /// The symbol is a weak one nobody defines; its address is zero and no range is checked.
    pub absent: bool,
}

/// What one section's relocations are done in.
#[derive(Debug)]
pub struct Site<'a> {
    pub machine: Machine,
    /// The words have their high byte first.
    pub big: bool,
    /// The section's bytes as the object has them, where the `REL` form's addends are read.
    pub original: &'a [u8],
    /// The section's address in the program.
    pub address: u32,
    pub relocs: &'a [Reloc],
    /// The value of `_gp`, when the layout defines it.
    pub gp: Option<u32>,
    /// The object's own `gp`.
    pub own_gp: u32,
}

/// The lower half of a word with its sign.
fn low(word: u32) -> u32 {
    i32::from(word as u16 as i16) as u32
}

/// The word with `half` as its lower half.
fn with_low(word: u32, half: u32) -> u32 {
    word & 0xffff_0000 | half & 0xffff
}

impl Site<'_> {
    /// Does relocation `index` of the section, writing into `out`, the section's bytes in the
    /// program.
    ///
    /// # Errors
    /// With what is wrong, when the kind is not known, a value does not fit its field, or the
    /// record points past the section.
    pub fn apply(&self, out: &mut [u8], index: usize, target: Target) -> Result<(), String> {
        match self.machine {
            Machine::Mips => self.mips(out, index, target),
            Machine::Sh => self.sh(out, index, target),
        }
    }

    fn word(&self, at: u32) -> Result<u32, String> {
        Order(self.big).u32(self.original, at as usize).ok_or_else(|| "a relocation points past the end of its section".to_owned())
    }

    /// What the paired lower half adds to an upper half of the `REL` form: that of the next
    /// `R_MIPS_LO16` for the same symbol, or of the last one before when none follows.
    fn paired_low(&self, index: usize) -> Result<u32, String> {
        let symbol = self.relocs[index].symbol;
        let is_pair = |r: &&Reloc| r.kind == R_MIPS_LO16 && r.symbol == symbol;
        let pair = self.relocs[index + 1..].iter().find(is_pair).or_else(|| self.relocs[..index].iter().rev().find(is_pair));
        match pair {
            Some(pair) => Ok(low(self.word(pair.at)?)),
            None => Err("an upper half (R_MIPS_HI16) has no lower half (R_MIPS_LO16) for the same symbol".to_owned()),
        }
    }

    fn mips(&self, out: &mut [u8], index: usize, target: Target) -> Result<(), String> {
        let reloc = self.relocs[index];
        if matches!(reloc.kind, R_MIPS_NONE | R_MIPS_JALR) {
            return Ok(());
        }
        let has = self.word(reloc.at)?;
        let (s, p) = (target.address, self.address.wrapping_add(reloc.at));
        let given = reloc.addend.map(|a| a as u32);
        let gp = || self.gp.ok_or_else(|| "a gp-relative relocation, and the layout defines no _gp".to_owned());
        let own_gp = if target.local { self.own_gp } else { 0 };
        let word = match reloc.kind {
            R_MIPS_32 => s.wrapping_add(given.unwrap_or(has)),
            R_MIPS_26 => {
                let to = s.wrapping_add(given.unwrap_or((has & 0x03ff_ffff) << 2));
                if !target.absent && ((to ^ p.wrapping_add(4)) & 0xf000_0000 != 0 || to & 3 != 0) {
                    return Err(format!("a jump to {to:#x} does not reach from {p:#x}"));
                }
                has & 0xfc00_0000 | (to >> 2) & 0x03ff_ffff
            }
            R_MIPS_HI16 => {
                let a = match given {
                    Some(a) => a,
                    None => (has << 16).wrapping_add(self.paired_low(index)?),
                };
                with_low(has, s.wrapping_add(a).wrapping_add(0x8000) >> 16)
            }
            R_MIPS_LO16 => with_low(has, s.wrapping_add(given.unwrap_or(low(has)))),
            R_MIPS_GPREL16 | R_MIPS_LITERAL => {
                let value = s.wrapping_add(given.unwrap_or(low(has))).wrapping_add(own_gp).wrapping_sub(gp()?);
                if i16::try_from(value as i32).is_err() {
                    return Err(format!("{s:#x} is too far from _gp for 16 bits"));
                }
                with_low(has, value)
            }
            R_MIPS_GPREL32 => s.wrapping_add(given.unwrap_or(has)).wrapping_add(own_gp).wrapping_sub(gp()?),
            R_MIPS_PC16 => {
                let distance = s.wrapping_add(given.unwrap_or(low(has) << 2)).wrapping_sub(p) as i32;
                if !target.absent && (distance & 3 != 0 || i16::try_from(distance >> 2).is_err()) {
                    return Err(format!("a branch to {s:#x} does not reach from {p:#x}"));
                }
                with_low(has, (distance >> 2) as u32)
            }
            R_MIPS_PC32 => s.wrapping_add(given.unwrap_or(has)).wrapping_sub(p),
            kind => return Err(format!("a MIPS relocation of kind {kind}, which this linker does not do")),
        };
        Order(self.big).set32(out, reloc.at as usize, word);
        Ok(())
    }

    fn sh(&self, out: &mut [u8], index: usize, target: Target) -> Result<(), String> {
        let reloc = self.relocs[index];
        if reloc.kind == R_SH_NONE || (R_SH_SWITCH16..=R_SH_LABEL).contains(&reloc.kind) {
            return Ok(());
        }
        if matches!(reloc.kind, R_SH_DIR8WPN | R_SH_IND12W | R_SH_DIR8WPL | R_SH_DIR8WPZ) {
            return self.sh_distance(out, reloc, target);
        }
        let has = self.word(reloc.at)?;
        let value = target.address.wrapping_add(reloc.addend.unwrap_or(0) as u32).wrapping_add(has);
        let word = match reloc.kind {
            R_SH_DIR32 => value,
            R_SH_REL32 => value.wrapping_sub(self.address.wrapping_add(reloc.at)),
            kind => return Err(format!("a SuperH relocation of kind {kind}, which this linker does not do")),
        };
        Order(self.big).set32(out, reloc.at as usize, word);
        Ok(())
    }

    /// An instruction of 16 bits whose low bits hold the distance to the symbol.
    fn sh_distance(&self, out: &mut [u8], reloc: Reloc, target: Target) -> Result<(), String> {
        let order = Order(self.big);
        let at = reloc.at as usize;
        let has = order.u16(self.original, at).ok_or_else(|| "a relocation points past the end of its section".to_owned())?;
        // The field's width, whether it has a sign, and the bytes its unit is.
        let (bits, signed, unit) = match reloc.kind {
            R_SH_DIR8WPN => (8, true, 2),
            R_SH_IND12W => (12, true, 2),
            R_SH_DIR8WPZ => (8, false, 2),
            _ => (8, false, 4),
        };
        let mask = (1u32 << bits) - 1;
        let field = u32::from(has) & mask;
        let p = self.address.wrapping_add(reloc.at);
        let from = if reloc.kind == R_SH_DIR8WPL { p & !3 } else { p };
        // What the field had is added to the symbol, and the processor counts from four bytes on.
        let in_field = || {
            let count = if signed { (field ^ (1 << (bits - 1))).wrapping_sub(1 << (bits - 1)) } else { field };
            count.wrapping_mul(unit).wrapping_sub(4)
        };
        let a = reloc.addend.map_or_else(in_field, |a| a as u32);
        let distance = i64::from(target.address.wrapping_add(a).wrapping_sub(from) as i32);
        let count = distance / i64::from(unit);
        let reach = if signed { -(1i64 << (bits - 1))..1i64 << (bits - 1) } else { 0..1i64 << bits };
        if !target.absent && (distance % i64::from(unit) != 0 || !reach.contains(&count)) {
            return Err(format!("{:#x} is out of reach from the instruction at {p:#x}", target.address));
        }
        let word = u32::from(has) & !mask | count as u32 & mask;
        let bytes = if self.big { (word as u16).to_be_bytes() } else { (word as u16).to_le_bytes() };
        out.get_mut(at..at + 2).ok_or_else(|| "a relocation points past the end of its section".to_owned())?.copy_from_slice(&bytes);
        Ok(())
    }
}
