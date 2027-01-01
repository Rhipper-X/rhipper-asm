//! The Saturn's disc: the system area's first 256 bytes, the system ID ([`SystemId`]), and an ISO
//! 9660 volume of 2048-byte sectors whose first file of the root is the program the boot code
//! loads, the first-read file ([`pack`]).
//!
//! The rest of the system area, from `0x100` to `0x8000`, is on a licensed disc the console
//! maker's security code, the area code blocks and the boot code. None of it is made here. The
//! caller gives those bytes ([`SaturnDisc::code`]) and they are written as they are; without them
//! the region is zeros and the image is a volume with a system ID, which the console's own boot
//! ROM does not start.
//!
//! Nothing of this repository reads a Saturn disc, so the system ID's layout, the memory a
//! first-read file may load to and the rule that the first-read file is the root's first are all
//! written from the public descriptions of the format and checked against nothing but this
//! module's own reader. The file system is read back by the repository's ISO 9660 reader.

use anyhow::{Result, ensure};

use crate::Linked;
use crate::iso::{self, File, Volume};

/// The size of the system area: the first 16 sectors of the disc.
pub const SYSTEM_AREA: usize = 0x8000;
/// The size of the system ID at its start.
pub const ID_SIZE: usize = 0x100;
/// What a Saturn disc's system area starts with.
pub const HARDWARE_ID: &str = "SEGA SEGASATURN";

/// The two blocks of work RAM a first-read file may load to: the high one past the 16 KiB the
/// boot ROM keeps at its start, and the low one.
pub const HIGH_RAM: (u64, u64) = (0x0600_4000, 0x0610_0000);
pub const LOW_RAM: (u64, u64) = (0x0020_0000, 0x0030_0000);

/// The system ID. Each text field is a fixed run of characters filled up with spaces; here they
/// are without the filling. The numbers are big-endian on the disc.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemId {
    /// `SEGA SEGASATURN`.
    pub hardware_id: String,
    pub maker_id: String,
    pub product_number: String,
    /// `V1.000`.
    pub version: String,
    /// `YYYYMMDD`.
    pub release_date: String,
    /// The kind of disc and which of how many it is: `CD-1/1`.
    pub device_info: String,
    /// The areas the disc is for, a letter each, ten at most: `JTUE`.
    pub area_symbols: String,
    pub peripherals: String,
    pub title: String,
    /// The size of the boot code in the system area.
    pub ip_size: u32,
    /// Where the two processors' stacks start; zero leaves the boot ROM's own.
    pub stack_master: u32,
    pub stack_slave: u32,
    /// Where the first-read file is loaded and entered, and its size.
    pub first_read_address: u32,
    pub first_read_size: u32,
}

/// Where each text field is: its offset and its length, in the order of [`SystemId`]'s fields.
const FIELDS: [(usize, usize); 9] =
    [(0x00, 16), (0x10, 16), (0x20, 10), (0x2a, 6), (0x30, 8), (0x38, 8), (0x40, 10), (0x50, 16), (0x60, 112)];
const FIELD_NAMES: [&str; 9] = [
    "the hardware id",
    "the maker id",
    "the product number",
    "the version",
    "the release date",
    "the device information",
    "the area symbols",
    "the peripherals",
    "the title",
];
/// Where each number is, in the order of [`SystemId`]'s fields.
const NUMBERS: [usize; 5] = [0xe0, 0xe8, 0xec, 0xf0, 0xf4];
/// The runs of the system ID that are no field: spaces after the area symbols, zeros elsewhere.
const SPACES: (usize, usize) = (0x4a, 0x50);

impl SystemId {
    /// A system ID with the hardware id and the fields a disc of one has.
    pub fn new(title: &str) -> Self {
        Self {
            hardware_id: HARDWARE_ID.to_owned(),
            device_info: "CD-1/1".to_owned(),
            version: "V1.000".to_owned(),
            title: title.to_owned(),
            ..Self::default()
        }
    }

    fn fields(&self) -> [&String; 9] {
        [
            &self.hardware_id,
            &self.maker_id,
            &self.product_number,
            &self.version,
            &self.release_date,
            &self.device_info,
            &self.area_symbols,
            &self.peripherals,
            &self.title,
        ]
    }

    fn fields_mut(&mut self) -> [&mut String; 9] {
        [
            &mut self.hardware_id,
            &mut self.maker_id,
            &mut self.product_number,
            &mut self.version,
            &mut self.release_date,
            &mut self.device_info,
            &mut self.area_symbols,
            &mut self.peripherals,
            &mut self.title,
        ]
    }

    fn numbers(&self) -> [u32; 5] {
        [self.ip_size, self.stack_master, self.stack_slave, self.first_read_address, self.first_read_size]
    }

    /// Reads the system ID at the start of the system area `area`.
    pub fn read(area: &[u8]) -> Result<Self> {
        check(area)?;
        let mut id = Self::default();
        for (field, (at, len)) in id.fields_mut().into_iter().zip(FIELDS) {
            String::from_utf8_lossy(&area[at..at + len]).trim_end_matches([' ', '\0']).clone_into(field);
        }
        let number = |n: usize| u32::from_be_bytes([area[NUMBERS[n]], area[NUMBERS[n] + 1], area[NUMBERS[n] + 2], area[NUMBERS[n] + 3]]);
        (id.ip_size, id.stack_master, id.stack_slave) = (number(0), number(1), number(2));
        (id.first_read_address, id.first_read_size) = (number(3), number(4));
        Ok(id)
    }

    /// Writes the system ID into the first 256 bytes of `area`: each text field filled up with
    /// spaces, the numbers, and zeros where the ID has no field. Nothing past those bytes is
    /// touched. A field longer than its place, or one with other than printable ASCII
    /// characters, is refused and `area` is left as it was.
    pub fn write(&self, area: &mut [u8]) -> Result<()> {
        ensure!(area.len() >= ID_SIZE, "the system area is {:#x} bytes, less than the {ID_SIZE:#x} of its ID", area.len());
        ensure!(self.hardware_id == HARDWARE_ID, "the hardware id is {:?}, not {HARDWARE_ID:?}", self.hardware_id);
        for ((field, (_, len)), name) in self.fields().into_iter().zip(FIELDS).zip(FIELD_NAMES) {
            ensure!(field.len() <= len, "{name} {field:?} is {} characters, more than its {len}", field.len());
            ensure!(field.bytes().all(|b| (0x20..0x7f).contains(&b)), "{name} {field:?} has characters that are not printable ASCII");
        }
        area[..ID_SIZE].fill(0);
        area[SPACES.0..SPACES.1].fill(b' ');
        for (field, (at, len)) in self.fields().into_iter().zip(FIELDS) {
            area[at..at + len].fill(b' ');
            area[at..at + field.len()].copy_from_slice(field.as_bytes());
        }
        for (number, at) in self.numbers().into_iter().zip(NUMBERS) {
            area[at..at + 4].copy_from_slice(&number.to_be_bytes());
        }
        Ok(())
    }
}

/// Refuses bytes that do not start as a Saturn disc's system area does.
fn check(area: &[u8]) -> Result<()> {
    ensure!(area.len() >= ID_SIZE, "the system area is {:#x} bytes, less than the {ID_SIZE:#x} of its ID", area.len());
    ensure!(area.starts_with(HARDWARE_ID.as_bytes()), "the system area does not start with {HARDWARE_ID:?}");
    Ok(())
}

/// The system area of a disc: `id` in its first 256 bytes and `code`, the caller's bytes of the
/// security code, the area code blocks and the boot code, from `0x100` on; zeros after them.
pub fn system_area(id: &SystemId, code: &[u8]) -> Result<Vec<u8>> {
    let room = SYSTEM_AREA - ID_SIZE;
    ensure!(code.len() <= room, "the code after the system ID is {:#x} bytes, more than the {room:#x} of the system area", code.len());
    let mut area = vec![0u8; SYSTEM_AREA];
    id.write(&mut area)?;
    area[ID_SIZE..ID_SIZE + code.len()].copy_from_slice(code);
    Ok(area)
}

/// The first-read file of `linked` and where it loads: the program's bytes from its lowest
/// address on. The program must fit, with its BSS, one of the two blocks of work RAM, and be
/// entered at its first byte, where the boot code jumps.
pub fn first_read(linked: &Linked) -> Result<(u32, Vec<u8>)> {
    let image = linked.image()?;
    let size = image.end() - image.base;
    let fits = [HIGH_RAM, LOW_RAM].into_iter().find(|(from, to)| image.base >= *from && image.end() <= *to);
    ensure!(
        fits.is_some(),
        "the program's {size:#x} bytes at {:#010x} fit neither block of work RAM ({:#x} bytes at {:#010x}, {:#x} at {:#010x})",
        image.base,
        HIGH_RAM.1 - HIGH_RAM.0,
        HIGH_RAM.0,
        LOW_RAM.1 - LOW_RAM.0,
        LOW_RAM.0
    );
    ensure!(
        linked.entry == image.base,
        "the entry point is {:#010x}, not {:#010x} where the first-read file is loaded and entered",
        linked.entry,
        image.base
    );
    Ok((image.base as u32, image.bytes))
}

/// A disc: its system area and its files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SaturnDisc {
    /// The system ID. [`pack`] sets its first-read address and size from the program.
    pub id: SystemId,
    /// The bytes of the system area from `0x100` on: the security code, the area code blocks and
    /// the boot code of a licensed disc, which are the caller's to give.
    pub code: Vec<u8>,
    /// The name of the first-read file in the root of the disc. It must be the first of the
    /// root's names in their order.
    pub first_read_name: String,
    pub program: Linked,
    pub volume_id: String,
    pub date: iso::Date,
    /// The other files of the disc.
    pub files: Vec<File>,
}

/// What the volume descriptor of a disc for this console names as its system.
pub const SYSTEM_ID: &str = "SEGA SEGASATURN";

/// The image of `disc`: 2048-byte sectors, an `.iso`.
pub fn pack(disc: &SaturnDisc) -> Result<Vec<u8>> {
    let (address, bytes) = first_read(&disc.program)?;
    let name = &disc.first_read_name;
    ensure!(!name.contains('/'), "the first-read file {name:?} is not in the root of the disc");
    let first = format!("{name};1");
    for file in &disc.files {
        // A directory's identifier is its name, a file's its name and its version.
        let (root, below) = file.path.split_once('/').map_or((file.path.as_str(), false), |(root, _)| (root, true));
        let id = if below { root.to_owned() } else { format!("{root};1") };
        ensure!(first.as_bytes() < id.as_bytes(), "the first-read file {name:?} comes after {root:?} in the root of the disc");
    }
    let id = SystemId { first_read_address: address, first_read_size: bytes.len() as u32, ..disc.id.clone() };
    let mut files = vec![File::new(name, bytes)];
    files.extend(disc.files.iter().cloned());
    iso::write(&Volume {
        system_area: system_area(&id, &disc.code)?,
        system_id: SYSTEM_ID.to_owned(),
        volume_id: disc.volume_id.clone(),
        date: disc.date,
        xa: false,
        files,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ra_asm_platform::iso::Iso;

    use super::*;
    use crate::Segment;

    fn id() -> SystemId {
        SystemId {
            maker_id: "SEGA TP T-000".to_owned(),
            product_number: "T-00000G".to_owned(),
            release_date: "20261231".to_owned(),
            area_symbols: "JTUE".to_owned(),
            peripherals: "J".to_owned(),
            ip_size: 0x1800,
            stack_master: 0x0600_2000,
            stack_slave: 0x0600_1000,
            ..SystemId::new("A TEST DISC")
        }
    }

    /// The fields of a system ID as the bytes at their documented places, read without this
    /// module's tables.
    fn text(area: &[u8], from: usize, to: usize) -> &str {
        std::str::from_utf8(&area[from..to]).unwrap()
    }

    fn word(area: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(area[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn every_field_of_the_system_id_is_where_the_format_has_it() {
        let mut id = id();
        (id.first_read_address, id.first_read_size) = (0x0600_4000, 0x1234);
        let code: Vec<u8> = (0..0x2000).map(|n| (n % 251) as u8 | 1).collect();
        let area = system_area(&id, &code).unwrap();
        assert_eq!(area.len(), SYSTEM_AREA);
        assert_eq!(text(&area, 0x00, 0x10), "SEGA SEGASATURN ");
        assert_eq!(text(&area, 0x10, 0x20), "SEGA TP T-000   ");
        assert_eq!(text(&area, 0x20, 0x2a), "T-00000G  ");
        assert_eq!(text(&area, 0x2a, 0x30), "V1.000");
        assert_eq!(text(&area, 0x30, 0x38), "20261231");
        assert_eq!(text(&area, 0x38, 0x40), "CD-1/1  ");
        assert_eq!(text(&area, 0x40, 0x50), "JTUE            ");
        assert_eq!(text(&area, 0x50, 0x60), "J               ");
        assert_eq!(text(&area, 0x60, 0xd0).trim_end(), "A TEST DISC");
        assert!(area[0xd0..0xe0].iter().chain(&area[0xe4..0xe8]).chain(&area[0xf8..0x100]).all(|&b| b == 0));
        assert_eq!([0xe0, 0xe8, 0xec, 0xf0, 0xf4].map(|at| word(&area, at)), [0x1800, 0x0600_2000, 0x0600_1000, 0x0600_4000, 0x1234]);
        assert_eq!(&area[ID_SIZE..ID_SIZE + code.len()], &code[..], "the code after the ID is the caller's, as it was given");
        assert!(area[ID_SIZE + code.len()..].iter().all(|&b| b == 0));
        assert_eq!(SystemId::read(&area).unwrap(), id);
    }

    #[test]
    fn writing_the_id_touches_nothing_after_it_and_refuses_a_long_field() {
        let mut area = vec![0x5a; SYSTEM_AREA];
        let mut id = id();
        id.write(&mut area).unwrap();
        assert!(area[ID_SIZE..].iter().all(|&b| b == 0x5a));
        assert_eq!(SystemId::read(&area).unwrap(), id);
        let before = area.clone();
        id.version = "V1.000000".to_owned();
        let err = id.write(&mut area).unwrap_err().to_string();
        assert!(err.contains("the version") && err.contains('6'), "{err}");
        assert_eq!(area, before);
        id.version = "V1.000".to_owned();
        id.hardware_id = "SEGA SEGAKATANA".to_owned();
        assert!(id.write(&mut area).is_err(), "another console's id");
        assert!(SystemId::read(&vec![0; SYSTEM_AREA]).is_err());
        assert!(SystemId::read(&area[..0x80]).is_err());
        assert!(system_area(&self::id(), &vec![0; SYSTEM_AREA]).unwrap_err().to_string().contains("0x7f00"));
    }

    fn disc() -> SaturnDisc {
        SaturnDisc {
            id: id(),
            code: vec![0x11; 0x1000],
            first_read_name: "0.BIN".to_owned(),
            program: Linked {
                entry: 0x0600_4000,
                segments: vec![Segment::code(0x0600_4000, (0..=255).collect()), Segment::data(0x0600_5000, vec![5; 40], 0x800)],
            },
            volume_id: "A_DISC".to_owned(),
            date: iso::Date::default(),
            files: vec![File::new("DATA/LEVEL.BIN", vec![3; 5000]), File::new("ABS.TXT", b"text".to_vec())],
        }
    }

    #[test]
    fn the_disc_carries_the_system_area_and_the_first_read_file_first() {
        let disc = disc();
        let image = pack(&disc).unwrap();
        let (address, bytes) = first_read(&disc.program).unwrap();
        assert_eq!((address, bytes.len()), (0x0600_4000, 0x1028));
        let read = SystemId::read(&image[..SYSTEM_AREA]).unwrap();
        assert_eq!((read.first_read_address, read.first_read_size), (0x0600_4000, 0x1028));
        assert_eq!(SystemId { first_read_address: 0, first_read_size: 0, ..read }, disc.id);
        assert!(
            image[ID_SIZE..ID_SIZE + 0x1000].iter().all(|&b| b == 0x11) && image[ID_SIZE + 0x1000..SYSTEM_AREA].iter().all(|&b| b == 0)
        );

        let mut iso = Iso::open(Cursor::new(image.clone())).expect("a volume descriptor");
        assert_eq!(iso.file("0.BIN").as_deref(), Some(&bytes[..]));
        assert_eq!(iso.file("DATA/LEVEL.BIN").as_deref(), Some(&vec![3; 5000][..]));
        assert_eq!(iso.file("ABS.TXT").as_deref(), Some(&b"text"[..]));
        assert_eq!(iso.files()[0].0, "0.BIN", "the first-read file is the root's first");
        assert_eq!(&iso.sector(16).unwrap()[8..23], b"SEGA SEGASATURN");
        // It is also the first file on the disc after the directories.
        let place = iso.locate("0.BIN").unwrap().0;
        assert!(["DATA/LEVEL.BIN", "ABS.TXT"].iter().all(|path| iso.locate(path).unwrap().0 > place));
    }

    #[test]
    fn a_program_or_a_name_the_boot_code_would_not_find_is_refused() {
        let mut late = disc();
        late.first_read_name = "MAIN.BIN".to_owned();
        let err = pack(&late).unwrap_err().to_string();
        assert!(err.contains("MAIN.BIN") && err.contains("DATA"), "{err}");
        let mut elsewhere = disc();
        elsewhere.program = Linked::flat(0x0600_0000, 0x0600_0000, vec![0; 16]);
        assert!(pack(&elsewhere).unwrap_err().to_string().contains("0x06000000"));
        let mut big = disc();
        big.program = Linked { entry: 0x0020_0000, segments: vec![Segment::data(0x0020_0000, vec![0; 16], 0x10_0000)] };
        assert!(pack(&big).unwrap_err().to_string().contains("0x100010"));
        let mut entered = disc();
        entered.program.entry += 4;
        assert!(pack(&entered).unwrap_err().to_string().contains("entry point"));
        let low = Linked { entry: 0x0020_0000, segments: vec![Segment::data(0x0020_0000, vec![0; 16], 0x1000)] };
        assert_eq!(first_read(&low).unwrap().0, 0x0020_0000);
    }
}
