//! The Game Boy Advance's cartridge: the ROM as one file, which the console sees from
//! `0x08000000`. Its first 192 bytes are the header: an ARM branch to the program's entry point,
//! the logo, the title, the game code, the maker code, a fixed byte, the version and a checksum
//! of the bytes from the title on. The program follows from `0x080000c0`.
//!
//! The logo is the 156 bytes at `0x04` that the console's boot code compares with its own before
//! it starts a cartridge. They are the console maker's and are not in this crate: the caller
//! gives them as bytes, and a ROM made with zeros there is one the boot code does not start.
//!
//! The header's places and its checksum are the ones the repository's reader of these ROMs goes
//! by, and the tests hold this writer to it. The fields that reader does not look at (the unit
//! code and the device type, both written as zero, and the reserved bytes) are from the public
//! descriptions of the format.

use anyhow::{Result, ensure};

use crate::Linked;

/// Where the ROM is in the console's memory, and the most there is of it: 32 MiB.
pub const ROM: u64 = 0x0800_0000;
pub const ROM_SIZE: u64 = 0x200_0000;
/// The size of the header: the program's first byte is after it.
pub const HEADER_SIZE: usize = 0xc0;
/// The size of the logo, at `0x04`.
pub const LOGO_SIZE: usize = 156;

const LOGO: usize = 0x04;
const TITLE: (usize, usize) = (0xa0, 12);
const GAME_CODE: (usize, usize) = (0xac, 4);
const MAKER_CODE: (usize, usize) = (0xb0, 2);
const FIXED: (usize, u8) = (0xb2, 0x96);
const VERSION: usize = 0xbc;
const CHECKSUM: usize = 0xbd;
/// An ARM branch, always taken: the top byte of the header's first word.
const BRANCH: u32 = 0xea00_0000;

/// A cartridge: the program and what the header says beside its entry point.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GbaRom {
    /// The program. Its bytes start at `0x080000c0` or after; its entry point is ARM code in
    /// them. A ROM has no word of a program's BSS, which the program clears itself.
    pub program: Linked,
    /// The logo: [`LOGO_SIZE`] bytes the caller has, or none for zeros.
    pub logo: Vec<u8>,
    /// Twelve characters at most: capitals, digits and spaces.
    pub title: String,
    /// Four characters.
    pub game_code: String,
    /// Two characters.
    pub maker_code: String,
    pub version: u8,
}

/// The header's checksum of `rom`: the complement of the sum of the bytes from the title to the
/// version, less `0x19`.
pub fn checksum(rom: &[u8]) -> u8 {
    rom[TITLE.0..CHECKSUM].iter().fold(0u8, |sum, &byte| sum.wrapping_sub(byte)).wrapping_sub(0x19)
}

/// The ROM of `rom`: the header and the program after it, the gap between them zeros.
pub fn pack(rom: &GbaRom) -> Result<Vec<u8>> {
    let image = rom.program.image()?;
    let first = ROM + HEADER_SIZE as u64;
    ensure!(
        image.base >= first && image.file_end() <= ROM + ROM_SIZE,
        "the program's {:#x} bytes at {:#010x} are not in the ROM after its header, {:#x} bytes at {first:#010x}",
        image.bytes.len(),
        image.base,
        ROM_SIZE - HEADER_SIZE as u64
    );
    let entry = rom.program.entry;
    ensure!(
        (image.base..image.file_end()).contains(&entry) && entry.is_multiple_of(4),
        "the entry point {entry:#010x} is not a word of the program's bytes at {:#010x}",
        image.base
    );
    ensure!(
        rom.logo.is_empty() || rom.logo.len() == LOGO_SIZE,
        "the logo is {} bytes, not the {LOGO_SIZE} of the header's field",
        rom.logo.len()
    );
    let text = [
        ("title", &rom.title, TITLE, false),
        ("game code", &rom.game_code, GAME_CODE, true),
        ("maker code", &rom.maker_code, MAKER_CODE, true),
    ];
    for (name, field, (_, len), whole) in text {
        let plain = field.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ');
        ensure!(
            plain && field.len() <= len && (!whole || field.len() == len),
            "the {name} {field:?} is not {}{len} characters of capitals, digits and spaces",
            if whole { "" } else { "at most " }
        );
    }

    let mut out = vec![0u8; (image.file_end() - ROM) as usize];
    // The branch's offset counts words from two instructions after it.
    let offset = ((entry - ROM - 8) / 4) as u32;
    out[..4].copy_from_slice(&(BRANCH | offset).to_le_bytes());
    out[LOGO..LOGO + rom.logo.len()].copy_from_slice(&rom.logo);
    for (_, field, (at, _), _) in text {
        out[at..at + field.len()].copy_from_slice(field.as_bytes());
    }
    out[FIXED.0] = FIXED.1;
    out[VERSION] = rom.version;
    out[CHECKSUM] = checksum(&out);
    out[(image.base - ROM) as usize..].copy_from_slice(&image.bytes);
    Ok(out)
}

/// Takes the ROM `file` apart: the inverse of [`pack`]. The program comes back as everything
/// after the header, entered where the header's branch goes.
pub fn unpack(file: &[u8]) -> Result<GbaRom> {
    ensure!(
        file.len() > HEADER_SIZE && file.len() as u64 <= ROM_SIZE,
        "the file's {:#x} bytes are not a header's {HEADER_SIZE:#x} and a program in the {ROM_SIZE:#x} of a cartridge",
        file.len()
    );
    let first = u32::from_le_bytes([file[0], file[1], file[2], file[3]]);
    ensure!(first & 0xff00_0000 == BRANCH, "the file starts with {first:#010x}, which is no ARM branch");
    ensure!(file[FIXED.0] == FIXED.1, "the header has {:#04x} at {:#x}, not {:#04x}", file[FIXED.0], FIXED.0, FIXED.1);
    ensure!(
        file[CHECKSUM] == checksum(file),
        "the header's checksum is {:#04x}, and its bytes sum to {:#04x}",
        file[CHECKSUM],
        checksum(file)
    );
    // The offset is 24 bits with a sign; a branch backwards leaves the ROM.
    let entry = ROM + 8 + 4 * u64::from(first & 0x7f_ffff);
    ensure!(
        first & 0x80_0000 == 0 && entry >= ROM + HEADER_SIZE as u64 && entry < ROM + file.len() as u64,
        "the header's branch {first:#010x} does not go into the program"
    );
    let text = |(at, len): (usize, usize)| String::from_utf8_lossy(&file[at..at + len]).trim_end_matches('\0').to_owned();
    let logo = &file[LOGO..LOGO + LOGO_SIZE];
    Ok(GbaRom {
        program: Linked::flat(entry, ROM + HEADER_SIZE as u64, file[HEADER_SIZE..].to_vec()),
        logo: if logo.iter().all(|&b| b == 0) { Vec::new() } else { logo.to_vec() },
        title: text(TITLE),
        game_code: text(GAME_CODE),
        maker_code: text(MAKER_CODE),
        version: file[VERSION],
    })
}

#[cfg(test)]
mod tests {
    use ra_asm_pe::image::{GBA_ROM, Image};

    use super::*;
    use crate::Segment;

    fn rom() -> GbaRom {
        GbaRom {
            program: Linked {
                entry: 0x0800_00c8,
                segments: vec![Segment::code(0x0800_00c0, (1..=64).collect()), Segment::data(0x0800_0200, vec![7; 10], 0)],
            },
            // Bytes that stand for the caller's logo.
            logo: (0..LOGO_SIZE).map(|n| (n * 3 + 1) as u8).collect(),
            title: "A TEST ROM".to_owned(),
            game_code: "ATRE".to_owned(),
            maker_code: "ZZ".to_owned(),
            version: 3,
        }
    }

    #[test]
    fn every_field_of_the_header_is_where_the_format_has_it() {
        let rom = rom();
        let file = pack(&rom).unwrap();
        assert_eq!(file.len(), 0x20a);
        // The branch: to 0x080000c8, which is 0x30 words past the two after it.
        assert_eq!(&file[..4], &[0x30, 0, 0, 0xea]);
        assert_eq!(&file[4..0xa0], &rom.logo[..]);
        assert_eq!(&file[0xa0..0xac], b"A TEST ROM\0\0");
        assert_eq!((&file[0xac..0xb0], &file[0xb0..0xb2], file[0xb2]), (&b"ATRE"[..], &b"ZZ"[..], 0x96));
        assert!(file[0xb3..0xbc].iter().chain(&file[0xbe..0xc0]).all(|&b| b == 0));
        assert_eq!(file[0xbc], 3);
        // The checksum, summed here: the bytes from 0xa0 to 0xbc, the checksum and 0x19 come to
        // nothing.
        let sum = file[0xa0..=0xbd].iter().fold(0x19u8, |sum, &byte| sum.wrapping_add(byte));
        assert_eq!(sum, 0);
        assert_eq!(&file[0xc0..0x100], &rom.program.segments[0].bytes[..]);
        assert!(file[0x100..0x200].iter().all(|&b| b == 0));
        assert_eq!(&file[0x200..], &[7; 10]);
    }

    #[test]
    fn the_repository_knows_the_file_for_a_cartridge() {
        let file = pack(&rom()).unwrap();
        let image = Image::parse(file.clone()).unwrap();
        assert!(image.gba, "the header's branch, fixed byte and checksum are the reader's");
        assert_eq!(image.entry_point(), Some(GBA_ROM));
        // A header whose checksum is off is none to the reader.
        let mut off = file;
        off[0xa0] ^= 1;
        assert!(!Image::parse(off.clone()).is_ok_and(|image| image.gba));
        assert!(unpack(&off).unwrap_err().to_string().contains("checksum"));
    }

    #[test]
    fn a_rom_comes_apart_and_packs_to_the_same_bytes() {
        let rom = rom();
        let file = pack(&rom).unwrap();
        let back = unpack(&file).unwrap();
        assert_eq!((back.program.entry, back.program.segments.len()), (0x0800_00c8, 1));
        assert_eq!(
            (&back.logo, &back.title, &back.game_code, &back.maker_code, back.version),
            (&rom.logo, &rom.title, &rom.game_code, &rom.maker_code, 3)
        );
        assert_eq!(pack(&back).unwrap(), file);
        let plain = GbaRom { logo: Vec::new(), title: String::new(), ..rom };
        let file = pack(&plain).unwrap();
        assert!(file[4..0xac].iter().all(|&b| b == 0), "no logo is made");
        assert_eq!(unpack(&file).unwrap().logo, Vec::<u8>::new());
    }

    #[test]
    fn a_program_or_a_field_the_header_cannot_say_is_refused() {
        let with = |change: fn(&mut GbaRom)| {
            let mut rom = rom();
            change(&mut rom);
            pack(&rom).map(|_| ()).map_err(|err| err.to_string())
        };
        assert!(with(|r| r.program = Linked::flat(0x0800_0000, 0x0800_0000, vec![0; 0x100])).unwrap_err().contains("0x080000c0"));
        assert!(with(|r| r.program = Linked::flat(0x0200_0000, 0x0200_0000, vec![0; 0x100])).is_err(), "a program in RAM");
        assert!(with(|r| r.program.entry = 0x0800_00c2).unwrap_err().contains("entry point"));
        assert!(with(|r| r.program.entry = 0x0800_1000).unwrap_err().contains("entry point"));
        assert!(with(|r| r.logo.truncate(LOGO_SIZE - 1)).unwrap_err().contains("155"));
        assert!(with(|r| r.title = "A TITLE TOO LONG".to_owned()).unwrap_err().contains("title"));
        assert!(with(|r| r.game_code = "ATR".to_owned()).unwrap_err().contains("game code"));
        assert!(with(|r| r.maker_code = "zz".to_owned()).unwrap_err().contains("maker code"));
        assert!(unpack(&[0; 0x100]).is_err());
        assert!(unpack(&[0; 0x40]).is_err());
    }
}
