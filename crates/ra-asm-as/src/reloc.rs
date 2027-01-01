//! The ways an instruction or a data word holds an address it does not know yet, and how each is
//! filled in once the address is known.

use crate::Error;
use crate::text::Expr;

/// How the bytes at a place hold a symbol's address. The assembler's own list: a linker maps it to
/// whatever its object format calls each.
///
/// In what follows `S` is the symbol's address with the addend added, and `P` the address of the
/// place. An instruction is read and written in the machine's byte order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelocKind {
    /// Four bytes of data: `S`.
    Abs32,
    /// A MIPS branch: the low 16 bits hold `(S - (P + 4)) / 4`, signed.
    MipsBranch16,
    /// MIPS `j` and `jal`: the low 26 bits hold `S / 4`; `S` is in the 256-megabyte region of `P + 4`.
    MipsJump26,
    /// `%hi(S)`: the low 16 bits hold the upper half of `S`, one more when the lower half is
    /// negative as a signed 16-bit number, so that adding `%lo(S)` gives `S`.
    MipsHi16,
    /// `%lo(S)`: the low 16 bits hold the lower half of `S`.
    MipsLo16,
    /// SH `bt`, `bf`, `bt.s` and `bf.s`: the low 8 bits hold `(S - (P + 4)) / 2`, signed.
    ShBranch8,
    /// SH `bra` and `bsr`: the low 12 bits hold `(S - (P + 4)) / 2`, signed.
    ShBranch12,
    /// SH `mov.w` from the code: the low 8 bits hold `(S - (P + 4)) / 2`, unsigned.
    ShWord8,
    /// SH `mov.l` from the code and `mova`: the low 8 bits hold `(S - (P rounded down to four + 4)) / 4`,
    /// unsigned.
    ShLong8,
}

/// A symbol an instruction names and how its word will hold the address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fixup {
    pub(crate) kind: RelocKind,
    pub(crate) symbol: String,
    pub(crate) addend: i64,
}

impl RelocKind {
    /// The bytes at the place: four, or the two of an SH instruction.
    pub fn size(self) -> usize {
        match self {
            RelocKind::Abs32 | RelocKind::MipsBranch16 | RelocKind::MipsJump26 | RelocKind::MipsHi16 | RelocKind::MipsLo16 => 4,
            RelocKind::ShBranch8 | RelocKind::ShBranch12 | RelocKind::ShWord8 | RelocKind::ShLong8 => 2,
        }
    }

    /// Whether the place holds a distance from itself, which stays the same wherever the section
    /// goes: the assembler fills such a place in when the symbol is in the same section.
    pub fn relative(self) -> bool {
        matches!(self, RelocKind::MipsBranch16 | RelocKind::ShBranch8 | RelocKind::ShBranch12 | RelocKind::ShWord8 | RelocKind::ShLong8)
    }

    /// `word`, the bytes at the address `place`, holding the address `value`: the symbol's with the
    /// addend added. Refused when the address is out of reach or off the form's alignment.
    pub fn apply(self, word: u32, place: u64, value: u64) -> Result<u32, Error> {
        // A distance in the 32 bits of either machine's space.
        let from = |origin: u64| i64::from(value.wrapping_sub(origin) as u32 as i32);
        let field = |word: u32, bits: u32, distance: i64, unit: i64, signed: bool| {
            let scaled = distance / unit;
            let range = if signed { -(1i64 << (bits - 1))..(1i64 << (bits - 1)) } else { 0..(1i64 << bits) };
            if distance % unit != 0 || !range.contains(&scaled) {
                return Err(Error::Range(format!("{value:#x} is out of reach from {place:#x}")));
            }
            let mask = (1u32 << bits) - 1;
            Ok((word & !mask) | (scaled as u32 & mask))
        };
        match self {
            RelocKind::Abs32 => {
                let high = value >> 32;
                if high != 0 && high != u64::from(u32::MAX) {
                    return Err(Error::Range(format!("{value:#x} does not fit four bytes")));
                }
                Ok(value as u32)
            }
            RelocKind::MipsBranch16 => field(word, 16, from(place.wrapping_add(4)), 4, true),
            RelocKind::MipsJump26 => {
                if value & 3 != 0 || (value ^ place.wrapping_add(4)) & 0xf000_0000 != 0 {
                    return Err(Error::Range(format!("{value:#x} is not a word of the region of {place:#x}")));
                }
                Ok((word & 0xfc00_0000) | ((value >> 2) as u32 & 0x03ff_ffff))
            }
            RelocKind::MipsHi16 => Ok((word & 0xffff_0000) | ((value.wrapping_add(0x8000) >> 16) as u32 & 0xffff)),
            RelocKind::MipsLo16 => Ok((word & 0xffff_0000) | (value as u32 & 0xffff)),
            RelocKind::ShBranch8 => field(word, 8, from(place.wrapping_add(4)), 2, true),
            RelocKind::ShBranch12 => field(word, 12, from(place.wrapping_add(4)), 2, true),
            RelocKind::ShWord8 => field(word, 8, from(place.wrapping_add(4)), 2, false),
            RelocKind::ShLong8 => field(word, 8, from((place & !3).wrapping_add(4)), 4, false),
        }
    }

    /// `word` holding what `expr` names: a number is filled in now, a symbol is left for later.
    pub(crate) fn place(self, word: u32, place: u64, expr: Expr) -> Result<(u32, Option<Fixup>), Error> {
        match expr {
            Expr::Num(value) => Ok((self.apply(word, place, value as u64)?, None)),
            Expr::Sym { name, addend } => Ok((word, Some(Fixup { kind: self, symbol: name, addend }))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_halves_add_up() {
        for value in [0x8000_0400_u64, 0x8001_8000, 0x8001_ffff, 0x7fff, 0x8000] {
            let hi = RelocKind::MipsHi16.apply(0, 0, value).unwrap();
            let lo = RelocKind::MipsLo16.apply(0, 0, value).unwrap();
            assert_eq!((hi << 16).wrapping_add(lo as u16 as i16 as u32), value as u32);
        }
    }

    #[test]
    fn a_place_keeps_its_other_bits() {
        assert_eq!(RelocKind::MipsBranch16.apply(0x1440_0000, 0x100, 0xf8), Ok(0x1440_fffd));
        assert_eq!(RelocKind::MipsJump26.apply(0x0c00_0000, 0x8000_0400, 0x8000_1000), Ok(0x0c00_0400));
        assert_eq!(RelocKind::ShBranch12.apply(0xa000, 0x10, 0x10), Ok(0xaffe));
        assert_eq!(RelocKind::ShLong8.apply(0xd100, 0x12, 0x1c), Ok(0xd102));
    }

    #[test]
    fn what_is_out_of_reach_is_refused() {
        assert!(RelocKind::MipsBranch16.apply(0, 0, 0x40000).is_err());
        assert!(RelocKind::MipsBranch16.apply(0, 0, 0x102).is_err());
        assert!(RelocKind::MipsJump26.apply(0, 0x8000_0000, 0x9000_0000).is_err());
        assert!(RelocKind::ShBranch8.apply(0, 0, 0x200).is_err());
        assert!(RelocKind::ShWord8.apply(0, 0x10, 0x8).is_err());
        assert!(RelocKind::ShLong8.apply(0, 0, 0x6).is_err());
    }
}
