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
    /// PowerPC `b` and `bl`: the 24 bits above the low two hold `(S - P) / 4`, signed.
    PpcRel24,
    /// A PowerPC conditional branch: the 14 bits above the low two hold `(S - P) / 4`, signed.
    PpcRel14,
    /// PowerPC `ba` and `bla`: the 24 bits above the low two hold `S / 4`, signed.
    PpcAbs24,
    /// A PowerPC conditional branch to an absolute address: the 14 bits above the low two hold
    /// `S / 4`, signed.
    PpcAbs14,
    /// PowerPC `S@ha`: the low 16 bits hold the upper half of `S`, one more when the lower half is
    /// negative as a signed 16-bit number, so that adding `S@l` gives `S`.
    PpcHa16,
    /// PowerPC `S@h`: the low 16 bits hold the upper half of `S`.
    PpcHi16,
    /// PowerPC `S@l`: the low 16 bits hold the lower half of `S`.
    PpcLo16,
    /// PowerPC `S@l` in `ld`, `std` and their kin: the 14 bits above the low two hold the lower
    /// half of `S`, a multiple of four, without its low two bits.
    PpcLo16Ds,
    /// Eight bytes of data: `S`, on a machine of 64 bits.
    Abs64,
    /// Eight bytes of data: the base of the table of contents, `.TOC.@tocbase`, which only a
    /// linker knows. The second doubleword of a function's descriptor.
    PpcTocBase,
    /// PowerPC `S@toc`: the low 16 bits hold how far `S` is from the base of the table of
    /// contents, signed.
    PpcToc16,
    /// PowerPC `S@toc` in `ld`, `std` and their kin: the same distance, a multiple of four,
    /// without its low two bits.
    PpcToc16Ds,
    /// PowerPC `S@toc@ha`: the upper half of that distance, one more when the lower half is
    /// negative.
    PpcTocHa16,
    /// PowerPC `S@toc@l`: the lower half of that distance.
    PpcTocLo16,
    /// PowerPC `S@toc@l` in `ld`, `std` and their kin.
    PpcTocLo16Ds,
    /// Four bytes of data: `S - P`, signed.
    PpcRel32,
    /// Eight bytes of data: `S - P`, on a machine of 64 bits.
    PpcRel64,
    /// PowerPC `S@tprel`: the low 16 bits hold how far `S`, in a thread's own data, is from what
    /// the thread's register points at, signed.
    PpcThread16,
    /// PowerPC `S@tprel` in `ld`, `std` and their kin: the same distance, a multiple of four,
    /// without its low two bits.
    PpcThread16Ds,
    /// PowerPC `S@tprel@ha`: the upper half of that distance, one more when the lower half is
    /// negative.
    PpcThreadHa16,
    /// PowerPC `S@tprel@l`: the lower half of that distance.
    PpcThreadLo16,
    /// PowerPC `S@tprel@l` in `ld`, `std` and their kin.
    PpcThreadLo16Ds,
    /// ARM `b` and `bl`:the low 24 bits hold `(S - (P + 8)) / 4`, signed.
    ArmBranch24,
    /// ARM `blx` to Thumb code: the low 24 bits hold `(S - (P + 8)) / 4`, signed, and bit 24 the
    /// two bytes over that.
    ArmBlx24,
    /// An ARM load or store of a word or a byte by its distance: the low 12 bits hold how far
    /// `S` is from `P + 8`, below 4096, and bit 23 is set when `S` is not below it.
    ArmLiteral12,
    /// ARM `adr`: an `add` or a `sub` of the PC, by which way `S` is from `P + 8`, whose low 12
    /// bits hold how far, as eight bits rotated right by an even count.
    ArmAdr,
    /// A Thumb conditional branch: the low 8 bits hold `(S - (P + 4)) / 2`, signed.
    ThumbBranch8,
    /// Thumb `b`: the low 11 bits hold `(S - (P + 4)) / 2`, signed.
    ThumbBranch11,
    /// Thumb `bl`, a pair of halfwords read as the four bytes lie, the first in the low half:
    /// the low 11 bits of the first hold the upper half of `(S - (P + 4)) / 2`, signed in 22
    /// bits, and the low 11 of the second the lower half.
    ThumbCall22,
    /// Thumb `blx` to ARM code, a pair as `bl` is: `(S - (P + 4 rounded down to four)) / 2`,
    /// with `S` a multiple of four.
    ThumbBlx22,
    /// A Thumb load from the code, and `adr`: the low 8 bits hold
    /// `(S - (P rounded down to four + 4)) / 4`, unsigned.
    ThumbPc8,
}

/// A symbol an instruction names and how its word will hold the address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fixup {
    pub(crate) kind: RelocKind,
    pub(crate) symbol: String,
    pub(crate) addend: i64,
}

impl RelocKind {
    /// The bytes at the place: four, the two of an SH instruction, or the eight of a doubleword
    /// of data.
    pub fn size(self) -> usize {
        match self {
            RelocKind::ShBranch8
            | RelocKind::ShBranch12
            | RelocKind::ShWord8
            | RelocKind::ShLong8
            | RelocKind::ThumbBranch8
            | RelocKind::ThumbBranch11
            | RelocKind::ThumbPc8 => 2,
            RelocKind::Abs64 | RelocKind::PpcTocBase | RelocKind::PpcRel64 => 8,
            RelocKind::PpcRel32
            | RelocKind::PpcThread16
            | RelocKind::PpcThread16Ds
            | RelocKind::PpcThreadHa16
            | RelocKind::PpcThreadLo16
            | RelocKind::PpcThreadLo16Ds
            | RelocKind::PpcToc16
            | RelocKind::PpcToc16Ds
            | RelocKind::PpcTocHa16
            | RelocKind::PpcTocLo16
            | RelocKind::PpcTocLo16Ds
            | RelocKind::Abs32
            | RelocKind::MipsBranch16
            | RelocKind::MipsJump26
            | RelocKind::MipsHi16
            | RelocKind::MipsLo16
            | RelocKind::PpcRel24
            | RelocKind::PpcRel14
            | RelocKind::PpcAbs24
            | RelocKind::PpcAbs14
            | RelocKind::PpcHa16
            | RelocKind::PpcHi16
            | RelocKind::PpcLo16
            | RelocKind::PpcLo16Ds
            | RelocKind::ArmBranch24
            | RelocKind::ArmBlx24
            | RelocKind::ArmLiteral12
            | RelocKind::ArmAdr
            | RelocKind::ThumbCall22
            | RelocKind::ThumbBlx22 => 4,
        }
    }

    /// Whether the place holds a distance from itself, which stays the same wherever the section
    /// goes: the assembler fills such a place in when the symbol is in the same section.
    pub fn relative(self) -> bool {
        matches!(self, RelocKind::MipsBranch16 | RelocKind::ShBranch8 | RelocKind::ShBranch12 | RelocKind::ShWord8 | RelocKind::ShLong8)
            || matches!(self, RelocKind::PpcRel24 | RelocKind::PpcRel14 | RelocKind::PpcRel32 | RelocKind::PpcRel64)
            || matches!(self, RelocKind::ArmBranch24 | RelocKind::ArmBlx24 | RelocKind::ArmLiteral12 | RelocKind::ArmAdr)
            || matches!(
                self,
                RelocKind::ThumbBranch8 | RelocKind::ThumbBranch11 | RelocKind::ThumbCall22 | RelocKind::ThumbBlx22 | RelocKind::ThumbPc8
            )
    }

    /// Whether the place holds a distance from the base of the table of contents.
    pub fn from_toc(self) -> bool {
        matches!(
            self,
            RelocKind::PpcToc16 | RelocKind::PpcToc16Ds | RelocKind::PpcTocHa16 | RelocKind::PpcTocLo16 | RelocKind::PpcTocLo16Ds
        )
    }

    /// `word`, the bytes at the address `place`, holding the address `value`: the symbol's with the
    /// addend added, or for a kind that is [`RelocKind::from_toc`] how far that is from the
    /// table's base. Refused when the address is out of reach or off the form's alignment, and for
    /// a doubleword of data, which is no word: its eight bytes are the value.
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
            // A doubleword is more than a word holds: the object's image writes it itself.
            RelocKind::Abs64 | RelocKind::PpcTocBase | RelocKind::PpcRel64 => {
                Err(Error::Range(format!("{value:#x} is a doubleword, which no instruction's word holds")))
            }
            RelocKind::PpcRel32 => i32::try_from(value.wrapping_sub(place) as i64)
                .map(i32::cast_unsigned)
                .map_err(|_| Error::Range(format!("{value:#x} is out of reach from {place:#x}"))),
            // Only a linker knows where the threads' data is, as it is with the table of contents.
            RelocKind::PpcThread16
            | RelocKind::PpcThread16Ds
            | RelocKind::PpcThreadHa16
            | RelocKind::PpcThreadLo16
            | RelocKind::PpcThreadLo16Ds => Err(Error::Range(format!("{value:#x} is no place in a thread's own data"))),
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
            RelocKind::MipsHi16 | RelocKind::PpcHa16 | RelocKind::PpcTocHa16 => {
                Ok((word & 0xffff_0000) | ((value.wrapping_add(0x8000) >> 16) as u32 & 0xffff))
            }
            RelocKind::MipsLo16 | RelocKind::PpcLo16 | RelocKind::PpcTocLo16 => Ok((word & 0xffff_0000) | (value as u32 & 0xffff)),
            RelocKind::ShBranch8 | RelocKind::ThumbBranch8 => field(word, 8, from(place.wrapping_add(4)), 2, true),
            RelocKind::ShBranch12 => field(word, 12, from(place.wrapping_add(4)), 2, true),
            RelocKind::ShWord8 => field(word, 8, from(place.wrapping_add(4)), 2, false),
            RelocKind::ShLong8 | RelocKind::ThumbPc8 => field(word, 8, from((place & !3).wrapping_add(4)), 4, false),
            RelocKind::PpcRel24 | RelocKind::PpcRel14 | RelocKind::PpcAbs24 | RelocKind::PpcAbs14 => {
                // A PowerPC branch keeps its low two bits: the field is above them.
                let bits = if matches!(self, RelocKind::PpcRel24 | RelocKind::PpcAbs24) { 24 } else { 14 };
                let origin = if matches!(self, RelocKind::PpcRel24 | RelocKind::PpcRel14) { place } else { 0 };
                Ok((word & !(((1 << bits) - 1) << 2)) | (field(0, bits, from(origin), 4, true)? << 2))
            }
            RelocKind::PpcHi16 => Ok((word & 0xffff_0000) | ((value >> 16) as u32 & 0xffff)),
            // The whole distance from the table, not a half of it: 32 KiB to each side.
            RelocKind::PpcToc16 | RelocKind::PpcToc16Ds if i16::try_from(value.cast_signed()).is_err() => {
                Err(Error::Range(format!("{:#x} from the table of contents does not fit 16 bits", value.cast_signed())))
            }
            RelocKind::PpcToc16 => Ok((word & 0xffff_0000) | (value as u32 & 0xffff)),
            RelocKind::PpcLo16Ds | RelocKind::PpcTocLo16Ds | RelocKind::PpcToc16Ds => {
                if value & 3 != 0 {
                    return Err(Error::Range(format!("{value:#x} is no multiple of four")));
                }
                Ok((word & 0xffff_0003) | (value as u32 & 0xfffc))
            }
            RelocKind::ArmBranch24 => field(word, 24, from(place.wrapping_add(8)), 4, true),
            RelocKind::ArmBlx24 => {
                // The offset in halfwords: the odd one is bit 24, the rest the field.
                let halves = field(0, 25, from(place.wrapping_add(8)), 2, true)?;
                Ok((word & 0xfe00_0000) | ((halves & 1) << 24) | ((halves >> 1) & 0x00ff_ffff))
            }
            RelocKind::ArmLiteral12 => {
                let distance = from(place.wrapping_add(8));
                let size = field(0, 12, distance.abs(), 1, false)?;
                Ok((word & 0xff7f_f000) | (u32::from(distance >= 0) << 23) | size)
            }
            RelocKind::ArmAdr => {
                // The distance as 32 bits, added, or what it is short of a whole turn, taken away.
                let distance = from(place.wrapping_add(8)) as u32;
                let (opcode, size) = crate::arm::rotated(distance)
                    .map(|size| (4, size))
                    .or_else(|| crate::arm::rotated(distance.wrapping_neg()).map(|size| (2, size)))
                    .ok_or_else(|| Error::Range(format!("{value:#x} is not at a distance from {place:#x} that `adr` holds")))?;
                Ok((word & 0xfe1f_f000) | (opcode << 21) | size)
            }
            RelocKind::ThumbBranch11 => field(word, 11, from(place.wrapping_add(4)), 2, true),
            RelocKind::ThumbCall22 | RelocKind::ThumbBlx22 => {
                let to_arm = self == RelocKind::ThumbBlx22;
                let origin = if to_arm { (place & !3).wrapping_add(4) } else { place.wrapping_add(4) };
                let halves = if to_arm { field(0, 21, from(origin), 4, true)? << 1 } else { field(0, 22, from(origin), 2, true)? };
                Ok((word & 0xf800_f800) | ((halves >> 11) & 0x7ff) | ((halves & 0x7ff) << 16))
            }
        }
    }

    /// `word` holding what `expr` names: a number is filled in now, a symbol is left for later.
    pub(crate) fn place(self, word: u32, place: u64, expr: Expr) -> Result<(u32, Option<Fixup>), Error> {
        match expr {
            // How far a number is from the table of contents only a linker knows.
            Expr::Num(_) if self.from_toc() => Err(Error::Symbol(".TOC.".to_owned())),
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
    fn a_distance_from_the_table_of_contents() {
        let below = (-0x8000i64).cast_unsigned();
        assert_eq!(RelocKind::PpcToc16.apply(0x3882_0000, 0, below), Ok(0x3882_8000));
        assert_eq!(RelocKind::PpcToc16Ds.apply(0xe882_0000, 0, 0x7ffc), Ok(0xe882_7ffc));
        assert!(RelocKind::PpcToc16.apply(0, 0, 0x8000).is_err());
        assert!(RelocKind::PpcToc16Ds.apply(0, 0, 0x7ffe).is_err());
        assert_eq!(RelocKind::PpcTocHa16.apply(0x3c62_0000, 0, 0x1_8000), Ok(0x3c62_0002));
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
