//! The Dreamcast's boot program, `1ST_READ.BIN`: the linked program as one flat run of bytes from
//! `0x8c010000`, where the boot ROM loads it and enters it. A disc of the CD-ROM kind carries the
//! file scrambled and the boot ROM puts it in order as it loads it; a GD-ROM or a development
//! load carries it plain. The file does not say which it is, so the caller names the [`Form`].
//! The scrambling itself is `ra-asm-format`'s.
//!
//! The disc's boot sector, `IP.BIN`, is its maker's code and is never made here. The caller gives
//! its bytes; [`IpMeta`] reads and writes the text fields of its first 256 bytes and nothing else.

use anyhow::{Result, ensure};
use ra_asm_format::dreamcast::{BASE, MAX_SIZE, RAM, RAM_SIZE};
pub use ra_asm_format::dreamcast::{FILE_NAME, scramble, unscramble};

use crate::{Linked, elf};

/// The form a `1ST_READ.BIN` is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// The bytes in the order they are in memory: a GD-ROM's or a development load's.
    Plain,
    /// The order a disc of the CD-ROM kind carries.
    Scrambled,
}

/// The plain image of `linked`: its bytes from `0x8c010000` on, the gaps between its segments as
/// zeros. The program must start and be entered there, and fit the RAM above it with its BSS.
pub fn flat(linked: &Linked) -> Result<Vec<u8>> {
    let image = linked.image()?;
    ensure!(image.base == BASE, "the program starts at {:#010x}, not at {BASE:#010x} where the boot ROM loads it", image.base);
    ensure!(linked.entry == BASE, "the entry point is {:#010x}, not {BASE:#010x} where the boot ROM enters the program", linked.entry);
    let size = image.end() - image.base;
    ensure!(
        size <= MAX_SIZE,
        "the program's {size:#x} bytes at {BASE:#010x} do not fit the {MAX_SIZE:#x} bytes of RAM left there ({RAM_SIZE:#x} bytes at {RAM:#010x})"
    );
    Ok(image.bytes)
}

/// The plain image of the linked program in the ELF file `elf`.
pub fn flat_of_elf(elf: &[u8]) -> Result<Vec<u8>> {
    flat(&elf::read(elf)?.0)
}

/// The `1ST_READ.BIN` of `linked` in `form`.
pub fn pack(linked: &Linked, form: Form) -> Result<Vec<u8>> {
    let plain = flat(linked)?;
    Ok(match form {
        Form::Plain => plain,
        Form::Scrambled => scramble(&plain),
    })
}

/// The program of a `1ST_READ.BIN` that is in `form`: the inverse of [`pack`]. The file has no
/// word of the program's BSS, so it comes back without one.
pub fn unpack(file: &[u8], form: Form) -> Result<Linked> {
    ensure!(!file.is_empty(), "the file is empty");
    ensure!(
        file.len() as u64 <= MAX_SIZE,
        "the file's {:#x} bytes do not fit the {MAX_SIZE:#x} bytes of RAM from {BASE:#010x}",
        file.len()
    );
    let plain = match form {
        Form::Plain => file.to_vec(),
        Form::Scrambled => unscramble(file),
    };
    Ok(Linked::flat(BASE, BASE, plain))
}

/// The size of the boot sector: the first 16 sectors of the disc's data.
pub const IP_SIZE: usize = 0x8000;
/// What a Dreamcast disc's boot sector starts with.
pub const HARDWARE_ID: &str = "SEGA SEGAKATANA";

/// The text fields at the start of a boot sector. Each is a fixed run of characters filled up with
/// spaces; here they are without the filling.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IpMeta {
    /// `SEGA SEGAKATANA`.
    pub hardware_id: String,
    pub maker_id: String,
    /// A four-digit sum of the product number and the version, the kind of disc and which of how
    /// many it is: `ABCD GD-ROM1/1`.
    pub device_info: String,
    /// The areas the disc is for: `JUE`.
    pub area_symbols: String,
    pub peripherals: String,
    pub product_number: String,
    pub version: String,
    /// `YYYYMMDD`.
    pub release_date: String,
    /// The name of the boot program on the disc: `1ST_READ.BIN`.
    pub boot_file: String,
    pub maker_name: String,
    pub title: String,
}

/// Where each field is: its offset and its length, in the order of [`IpMeta`]'s fields.
const FIELDS: [(usize, usize); 11] =
    [(0x00, 16), (0x10, 16), (0x20, 16), (0x30, 8), (0x38, 8), (0x40, 10), (0x4a, 6), (0x50, 16), (0x60, 16), (0x70, 16), (0x80, 128)];
const FIELD_NAMES: [&str; 11] = [
    "the hardware id",
    "the maker id",
    "the device information",
    "the area symbols",
    "the peripherals",
    "the product number",
    "the version",
    "the release date",
    "the boot file name",
    "the maker name",
    "the title",
];

impl IpMeta {
    fn fields(&self) -> [&String; 11] {
        [
            &self.hardware_id,
            &self.maker_id,
            &self.device_info,
            &self.area_symbols,
            &self.peripherals,
            &self.product_number,
            &self.version,
            &self.release_date,
            &self.boot_file,
            &self.maker_name,
            &self.title,
        ]
    }

    fn fields_mut(&mut self) -> [&mut String; 11] {
        [
            &mut self.hardware_id,
            &mut self.maker_id,
            &mut self.device_info,
            &mut self.area_symbols,
            &mut self.peripherals,
            &mut self.product_number,
            &mut self.version,
            &mut self.release_date,
            &mut self.boot_file,
            &mut self.maker_name,
            &mut self.title,
        ]
    }

    /// Reads the fields of the boot sector `ip`.
    pub fn read(ip: &[u8]) -> Result<Self> {
        check(ip)?;
        let mut meta = Self::default();
        for (field, (at, len)) in meta.fields_mut().into_iter().zip(FIELDS) {
            String::from_utf8_lossy(&ip[at..at + len]).trim_end_matches([' ', '\0']).clone_into(field);
        }
        Ok(meta)
    }

    /// Writes the fields into the boot sector `ip`, each filled up with spaces. Nothing past the
    /// fields is touched. A field longer than its place, or one with other than printable ASCII
    /// characters, is refused and `ip` is left as it was.
    pub fn write(&self, ip: &mut [u8]) -> Result<()> {
        check(ip)?;
        for ((field, (_, len)), name) in self.fields().into_iter().zip(FIELDS).zip(FIELD_NAMES) {
            ensure!(field.len() <= len, "{name} {field:?} is {} characters, more than its {len}", field.len());
            ensure!(field.bytes().all(|b| (0x20..0x7f).contains(&b)), "{name} {field:?} has characters that are not printable ASCII");
        }
        for (field, (at, len)) in self.fields().into_iter().zip(FIELDS) {
            ip[at..at + len].fill(b' ');
            ip[at..at + field.len()].copy_from_slice(field.as_bytes());
        }
        Ok(())
    }

    /// The sum the device information starts with: the CRC-16 of the product number and the
    /// version as their 16 bytes of the sector are (polynomial `0x1021`, from `0xffff`).
    pub fn device_sum(&self) -> u16 {
        let text = format!("{:<10}{:<6}", self.product_number, self.version);
        crc16(text.as_bytes())
    }

    /// Puts [`Self::device_sum`] into the first four characters of the device information.
    pub fn set_device_sum(&mut self) {
        let rest: String = self.device_info.chars().skip(4).collect();
        self.device_info = format!("{:04X}{rest}", self.device_sum());
    }
}

/// Refuses bytes that are not a Dreamcast boot sector.
fn check(ip: &[u8]) -> Result<()> {
    ensure!(ip.len() == IP_SIZE, "the boot sector is {:#x} bytes, not {IP_SIZE:#x}", ip.len());
    ensure!(ip.starts_with(HARDWARE_ID.as_bytes()), "the boot sector does not start with {HARDWARE_ID:?}");
    Ok(())
}

/// The CRC-16 of the CCITT, the high bit first, from `0xffff`.
fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xffff_u16;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 == 0 { crc << 1 } else { (crc << 1) ^ 0x1021 };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Segment, fixture};

    #[test]
    fn the_elf_fixture_makes_the_plain_boot_program_and_its_scrambled_form() {
        let plain = fixture("dc/1ST_READ.BIN");
        let scrambled = fixture("dc/1ST_READ.scrambled");
        let (linked, kind) = elf::read(&fixture("dc/hello.elf")).unwrap();
        assert_eq!((linked.entry, kind.machine, kind.big_endian), (BASE, elf::MACHINE_SH, false));
        assert_eq!(flat_of_elf(&fixture("dc/hello.elf")).unwrap(), plain, "the fixture's 1ST_READ.BIN is the plain form");
        assert_eq!(pack(&linked, Form::Plain).unwrap(), plain);
        assert_eq!(pack(&linked, Form::Scrambled).unwrap(), scrambled);
        assert_ne!(plain, scrambled);
    }

    #[test]
    fn a_boot_program_unpacks_from_either_form_and_packs_back() {
        let plain = fixture("dc/1ST_READ.BIN");
        let scrambled = fixture("dc/1ST_READ.scrambled");
        let program = unpack(&scrambled, Form::Scrambled).unwrap();
        assert_eq!(program, unpack(&plain, Form::Plain).unwrap());
        assert_eq!((program.entry, program.segments[0].address, &program.segments[0].bytes), (BASE, BASE, &plain));
        assert_eq!(pack(&program, Form::Scrambled).unwrap(), scrambled);
        assert_eq!(pack(&program, Form::Plain).unwrap(), plain);
    }

    #[test]
    fn a_program_that_does_not_fit_or_starts_elsewhere_is_refused() {
        let big = Linked { entry: BASE, segments: vec![Segment::data(BASE, vec![0; 0x100], 0xff_0000)] };
        let err = flat(&big).unwrap_err().to_string();
        assert!(err.contains("0xff0100") && err.contains("0xff0000"), "{err}");
        let err = flat(&Linked::flat(0x8c00_8000, 0x8c00_8000, vec![0; 4])).unwrap_err().to_string();
        assert!(err.contains("0x8c008000") && err.contains("0x8c010000"), "{err}");
        assert!(flat(&Linked::flat(BASE + 4, BASE, vec![0; 8])).unwrap_err().to_string().contains("entry point"));
        assert!(unpack(&[], Form::Plain).is_err());
    }

    /// A sector with the fields of a disc that does not exist and bytes after them that stand for
    /// the maker's code.
    fn sector() -> Vec<u8> {
        let mut ip = vec![0x5a; IP_SIZE];
        ip[..0x100].fill(b' ');
        ip[..15].copy_from_slice(HARDWARE_ID.as_bytes());
        ip[0x60..0x6c].copy_from_slice(FILE_NAME.as_bytes());
        ip
    }

    #[test]
    fn the_fields_of_a_boot_sector_are_read_and_written_and_nothing_else() {
        let mut ip = sector();
        let mut meta = IpMeta::read(&ip).unwrap();
        assert_eq!((meta.hardware_id.as_str(), meta.boot_file.as_str(), meta.title.as_str()), (HARDWARE_ID, FILE_NAME, ""));
        meta.title = "A TEST DISC".to_owned();
        meta.product_number = "T-00000".to_owned();
        meta.version = "V1.000".to_owned();
        meta.device_info = "0000 CD-ROM1/1".to_owned();
        meta.set_device_sum();
        assert_eq!(meta.device_info, format!("{:04X} CD-ROM1/1", crc16(b"T-00000   V1.000")));
        meta.write(&mut ip).unwrap();
        assert_eq!(IpMeta::read(&ip).unwrap(), meta);
        assert_eq!(&ip[0x80..0x90], b"A TEST DISC     ");
        assert!(ip[0x100..].iter().all(|&b| b == 0x5a), "the code after the fields is the maker's");

        let before = ip.clone();
        meta.version = "V1.000000".to_owned();
        let err = meta.write(&mut ip).unwrap_err().to_string();
        assert!(err.contains("the version") && err.contains('6'), "{err}");
        assert_eq!(ip, before);
        assert!(IpMeta::read(&ip[..0x100]).is_err(), "a sector of another size");
        assert!(IpMeta::read(&vec![0; IP_SIZE]).is_err(), "a sector of another console");
    }

    #[test]
    fn the_crc_is_the_ccitt_one_from_all_ones() {
        assert_eq!(crc16(b"123456789"), 0x29b1);
    }
}
