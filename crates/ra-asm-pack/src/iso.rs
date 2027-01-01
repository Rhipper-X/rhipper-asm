//! A disc's file system, ISO 9660, written: a [`Volume`] of files to an image of 2048-byte
//! sectors, and that image to the whole 2352-byte sectors of a mode 2 disc ([`raw_mode2`]).
//!
//! The image is the sixteen sectors of the system area, which are the caller's bytes or zeros; the
//! primary volume descriptor and the terminator after it; the two path tables; the directories,
//! the root first; and the files in the caller's order. Names are the standard's own: capitals,
//! digits and `_`, a file's with one `.` at most, and every file is version 1. A directory exists
//! because a file's path goes through it.
//!
//! With [`Volume::xa`] each directory record ends in the fourteen bytes a CD-ROM XA disc has
//! there and the descriptor carries the `CD-XA001` mark. Those two are written from the public
//! descriptions of the format and no reader of this repository looks at them.

use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};

use crate::align_up;

/// The bytes of a sector's user data, and of a whole sector as the drive reads it.
pub const SECTOR: usize = 2048;
pub const RAW: usize = 2352;
/// The sectors before the volume descriptor: the system area.
pub const SYSTEM_SECTORS: usize = 16;

/// What starts a data sector.
const SYNC: [u8; 12] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
/// The subheader of a mode 2 form 1 sector of data, which a sector has twice.
const SUBHEADER: [u8; 4] = [0, 0, 8, 0];
/// The sectors before the first of the program area: two seconds.
const PREGAP: u32 = 150;
/// The bytes a directory record of a CD-ROM XA disc ends in.
const XA_SIZE: usize = 14;
const XA_FILE: u16 = 0x0d55;
const XA_DIRECTORY: u16 = 0x8d55;
/// The levels of directories the standard allows, the root among them.
const DEPTH: usize = 8;

/// A file of a volume: its path from the root, the directories parted by `/`, and its bytes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct File {
    pub path: String,
    pub bytes: Vec<u8>,
}

impl File {
    pub fn new(path: &str, bytes: Vec<u8>) -> Self {
        Self { path: path.to_owned(), bytes }
    }
}

/// The time a volume and its records carry. The default, all zeros, is the standard's "not
/// given".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Date {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl Date {
    /// The seventeen bytes of a volume descriptor's time.
    fn long(self) -> [u8; 17] {
        let mut out = [b'0'; 17];
        if self != Self::default() {
            let text = format!("{:04}{:02}{:02}{:02}{:02}{:02}00", self.year, self.month, self.day, self.hour, self.minute, self.second);
            out[..16].copy_from_slice(text.as_bytes());
        }
        out[16] = 0;
        out
    }

    /// The seven bytes of a directory record's time.
    fn short(self) -> [u8; 7] {
        [self.year.saturating_sub(1900) as u8, self.month, self.day, self.hour, self.minute, self.second, 0]
    }
}

/// A volume to write.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Volume {
    /// The first sixteen sectors, or the start of them: the rest is zeros.
    pub system_area: Vec<u8>,
    /// The system the disc is for, 32 characters at most.
    pub system_id: String,
    /// The disc's name, 32 characters at most.
    pub volume_id: String,
    pub date: Date,
    /// Whether the volume is a CD-ROM XA one.
    pub xa: bool,
    pub files: Vec<File>,
}

/// A directory of the volume being laid out.
struct Dir {
    /// The names from the root to this directory.
    path: Vec<String>,
    /// The directory above, by its place in the list; the root's is itself.
    parent: usize,
    /// The records after the two a directory starts with, in the order of their identifiers.
    entries: Vec<Entry>,
    lba: u32,
    size: u32,
}

struct Entry {
    id: Vec<u8>,
    what: What,
}

#[derive(Clone, Copy)]
enum What {
    Dir(usize),
    File(usize),
}

/// Refuses a name the standard does not have.
fn check_name(name: &str, file: bool, path: &str) -> Result<()> {
    let most = if file { 30 } else { 31 };
    let dots = name.bytes().filter(|&b| b == b'.').count();
    let plain = name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'.');
    ensure!(
        !name.is_empty() && name != "." && name.len() <= most && plain && dots <= usize::from(file),
        "the name {name:?} of {path:?} is not one to {most} characters of capitals, digits and '_'{}",
        if file { " with one '.' at most" } else { "" }
    );
    Ok(())
}

/// The directories the files' paths go through, in the order of the path table: a level after a
/// level, each level in the order of the directories above and then of the names.
fn tree(files: &[File]) -> Result<Vec<Dir>> {
    let mut parts = Vec::new();
    let mut seen = BTreeSet::new();
    for file in files {
        let names: Vec<&str> = file.path.split('/').collect();
        ensure!(names.len() <= DEPTH, "the path {:?} is {} levels deep, more than the {DEPTH} a volume has", file.path, names.len());
        for (n, name) in names.iter().enumerate() {
            check_name(name, n + 1 == names.len(), &file.path)?;
        }
        ensure!(seen.insert(file.path.as_str()), "the volume has two files {:?}", file.path);
        ensure!(
            u32::try_from(file.bytes.len()).is_ok(),
            "the file {:?} is {:#x} bytes, more than a record can say",
            file.path,
            file.bytes.len()
        );
        parts.push(names);
    }
    let mut dirs = vec![Dir { path: Vec::new(), parent: 0, entries: Vec::new(), lba: 0, size: 0 }];
    let mut n = 0;
    while n < dirs.len() {
        let depth = dirs[n].path.len();
        let under = |names: &Vec<&str>| names.len() > depth && names[..depth].iter().zip(&dirs[n].path).all(|(a, b)| a == b);
        let below: BTreeSet<&str> =
            parts.iter().filter(|names| under(names) && names.len() > depth + 1).map(|names| names[depth]).collect();
        let mut entries = Vec::new();
        for (file, names) in parts.iter().enumerate() {
            if under(names) && names.len() == depth + 1 {
                ensure!(!below.contains(names[depth]), "{:?} is both a file and a directory", files[file].path);
                entries.push(Entry { id: format!("{};1", names[depth]).into_bytes(), what: What::File(file) });
            }
        }
        for name in below {
            let mut path = dirs[n].path.clone();
            path.push(name.to_owned());
            entries.push(Entry { id: name.as_bytes().to_vec(), what: What::Dir(dirs.len()) });
            dirs.push(Dir { path, parent: n, entries: Vec::new(), lba: 0, size: 0 });
        }
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        dirs[n].entries = entries;
        n += 1;
    }
    ensure!(u16::try_from(dirs.len()).is_ok(), "the volume has {} directories, more than a path table numbers", dirs.len());
    Ok(dirs)
}

/// A number as the standard has most of them: the low byte first and then the high byte first.
fn both32(value: u32) -> [u8; 8] {
    let mut out = [0; 8];
    out[..4].copy_from_slice(&value.to_le_bytes());
    out[4..].copy_from_slice(&value.to_be_bytes());
    out
}

fn both16(value: u16) -> [u8; 4] {
    let mut out = [0; 4];
    out[..2].copy_from_slice(&value.to_le_bytes());
    out[2..].copy_from_slice(&value.to_be_bytes());
    out
}

/// What a directory record says beside its identifier.
struct Record<'a> {
    id: &'a [u8],
    directory: bool,
    lba: u32,
    size: u32,
}

/// The bytes of a directory record with the identifier `id`.
fn record_len(id: &[u8], xa: bool) -> usize {
    align_up(33 + id.len(), 2) + if xa { XA_SIZE } else { 0 }
}

fn record(of: &Record, date: Date, xa: bool) -> Vec<u8> {
    let mut out = vec![0u8; record_len(of.id, xa)];
    out[0] = out.len() as u8;
    out[2..10].copy_from_slice(&both32(of.lba));
    out[10..18].copy_from_slice(&both32(of.size));
    out[18..25].copy_from_slice(&date.short());
    out[25] = if of.directory { 2 } else { 0 };
    out[28..32].copy_from_slice(&both16(1));
    out[32] = of.id.len() as u8;
    out[33..33 + of.id.len()].copy_from_slice(of.id);
    if xa {
        let at = out.len() - XA_SIZE;
        let attributes = if of.directory { XA_DIRECTORY } else { XA_FILE };
        out[at + 4..at + 6].copy_from_slice(&attributes.to_be_bytes());
        out[at + 6..at + 8].copy_from_slice(b"XA");
    }
    out
}

/// A directory's records one after another, none across the end of a sector, to whole sectors.
fn directory(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for record in records {
        if out.len() % SECTOR + record.len() > SECTOR {
            out.resize(align_up(out.len(), SECTOR), 0);
        }
        out.extend_from_slice(record);
    }
    out.resize(align_up(out.len(), SECTOR), 0);
    out
}

/// The records of the directory `n`, with what is known of where things lie.
fn records(dirs: &[Dir], n: usize, files: &[File], places: &[u32], volume: &Volume) -> Vec<Vec<u8>> {
    let dir = &dirs[n];
    let of_dir =
        |id: &'static [u8], dir: &Dir| record(&Record { id, directory: true, lba: dir.lba, size: dir.size }, volume.date, volume.xa);
    let mut out = vec![of_dir(&[0], dir), of_dir(&[1], &dirs[dir.parent])];
    for entry in &dir.entries {
        let of = match entry.what {
            What::Dir(at) => Record { id: &entry.id, directory: true, lba: dirs[at].lba, size: dirs[at].size },
            What::File(at) => Record { id: &entry.id, directory: false, lba: places[at], size: files[at].bytes.len() as u32 },
        };
        out.push(record(&of, volume.date, volume.xa));
    }
    out
}

/// A path table: a record a directory, with its first sector and the number of the one above.
fn path_table(dirs: &[Dir], big: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for dir in dirs {
        let id: &[u8] = dir.path.last().map_or(&[0], |name| name.as_bytes());
        let parent = dir.parent as u16 + 1;
        out.extend_from_slice(&[id.len() as u8, 0]);
        out.extend_from_slice(&if big { dir.lba.to_be_bytes() } else { dir.lba.to_le_bytes() });
        out.extend_from_slice(&if big { parent.to_be_bytes() } else { parent.to_le_bytes() });
        out.extend_from_slice(id);
        if id.len() % 2 == 1 {
            out.push(0);
        }
    }
    out
}

/// Puts `text` at `at` of `sector`, filled up with spaces to `len`.
fn put_text(sector: &mut [u8], at: usize, len: usize, text: &str) {
    sector[at..at + len].fill(b' ');
    sector[at..at + text.len()].copy_from_slice(text.as_bytes());
}

/// The image of `volume`: whole 2048-byte sectors, as many as the volume descriptor says.
pub fn write(volume: &Volume) -> Result<Vec<u8>> {
    let area = SYSTEM_SECTORS * SECTOR;
    ensure!(volume.system_area.len() <= area, "the system area is {:#x} bytes, more than its {area:#x}", volume.system_area.len());
    for (what, text) in [("system", &volume.system_id), ("volume", &volume.volume_id)] {
        ensure!(
            text.len() <= 32 && text.bytes().all(|b| (0x20..0x7f).contains(&b)),
            "the {what} identifier {text:?} is not 32 characters of printable ASCII at most"
        );
    }
    let date = volume.date;
    ensure!(
        date == Date::default() || (1900..=2155).contains(&date.year) && (1..=12).contains(&date.month) && (1..=31).contains(&date.day),
        "the date {}-{}-{} is none a record can say",
        date.year,
        date.month,
        date.day
    );
    let mut dirs = tree(&volume.files)?;

    // Where everything lies: the tables, the directories, the files.
    let table = path_table(&dirs, false).len();
    let table_sectors = table.div_ceil(SECTOR) as u64;
    let little = SYSTEM_SECTORS as u64 + 2;
    let big = little + table_sectors;
    let mut at = big + table_sectors;
    for dir in &mut dirs {
        let ends = dir.entries.iter().fold(2 * record_len(&[0], volume.xa), |at, entry| {
            let len = record_len(&entry.id, volume.xa);
            if at % SECTOR + len > SECTOR { align_up(at, SECTOR) + len } else { at + len }
        });
        dir.size = align_up(ends, SECTOR) as u32;
        dir.lba = at as u32;
        at += u64::from(dir.size) / SECTOR as u64;
    }
    let mut places = Vec::new();
    for file in &volume.files {
        places.push(at as u32);
        at += file.bytes.len().div_ceil(SECTOR) as u64;
    }
    let sectors = u32::try_from(at).ok().with_context(|| format!("the volume is {at:#x} sectors, more than its descriptor can say"))?;

    let mut out = vec![0u8; sectors as usize * SECTOR];
    out[..volume.system_area.len()].copy_from_slice(&volume.system_area);

    let descriptor = &mut out[area..area + SECTOR];
    descriptor[0] = 1;
    descriptor[1..6].copy_from_slice(b"CD001");
    descriptor[6] = 1;
    put_text(descriptor, 8, 32, &volume.system_id);
    put_text(descriptor, 40, 32, &volume.volume_id);
    descriptor[80..88].copy_from_slice(&both32(sectors));
    descriptor[120..124].copy_from_slice(&both16(1));
    descriptor[124..128].copy_from_slice(&both16(1));
    descriptor[128..132].copy_from_slice(&both16(SECTOR as u16));
    descriptor[132..140].copy_from_slice(&both32(table as u32));
    descriptor[140..144].copy_from_slice(&(little as u32).to_le_bytes());
    descriptor[148..152].copy_from_slice(&(big as u32).to_be_bytes());
    let root = record(&Record { id: &[0], directory: true, lba: dirs[0].lba, size: dirs[0].size }, date, false);
    descriptor[156..190].copy_from_slice(&root);
    // The names of the set, the publisher, the preparer and the application, and of three files.
    descriptor[190..813].fill(b' ');
    for at in [813, 830, 847, 864] {
        descriptor[at..at + 17].copy_from_slice(&if at == 813 || at == 830 { date } else { Date::default() }.long());
    }
    descriptor[881] = 1;
    if volume.xa {
        descriptor[1024..1032].copy_from_slice(b"CD-XA001");
    }
    let end = &mut out[area + SECTOR..area + 2 * SECTOR];
    end[0] = 0xff;
    end[1..6].copy_from_slice(b"CD001");
    end[6] = 1;

    for (lba, big) in [(little, false), (big, true)] {
        let bytes = path_table(&dirs, big);
        out[lba as usize * SECTOR..][..bytes.len()].copy_from_slice(&bytes);
    }
    for n in 0..dirs.len() {
        let bytes = directory(&records(&dirs, n, &volume.files, &places, volume));
        debug_assert_eq!(bytes.len(), dirs[n].size as usize);
        out[dirs[n].lba as usize * SECTOR..][..bytes.len()].copy_from_slice(&bytes);
    }
    for (file, place) in volume.files.iter().zip(places) {
        out[place as usize * SECTOR..][..file.bytes.len()].copy_from_slice(&file.bytes);
    }
    Ok(out)
}

/// The checksum's step a byte: the polynomial `0xd8018001`, the low bit first.
const EDC: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut edc = n as u32;
        let mut bit = 0;
        while bit < 8 {
            edc = if edc & 1 != 0 { (edc >> 1) ^ 0xd801_8001 } else { edc >> 1 };
            bit += 1;
        }
        table[n] = edc;
        n += 1;
    }
    table
};

/// A value of the correction's field times two.
const fn twice(v: u8) -> u8 {
    (v << 1) ^ if v & 0x80 != 0 { 0x1d } else { 0 }
}

/// The value whose double and itself sum to each.
const UNDO: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut v = 0;
    while v < 256 {
        table[(v as u8 ^ twice(v as u8)) as usize] = v as u8;
        v += 1;
    }
    table
};

/// One of the two parities over the sector from its header on: `major` codes of `minor` bytes.
fn parity(raw: &mut [u8], major: usize, minor: usize, mult: usize, step: usize, to: usize) {
    let size = major * minor;
    for code in 0..major {
        let mut at = (code >> 1) * mult + (code & 1);
        let (mut a, mut b) = (0u8, 0u8);
        for _ in 0..minor {
            let byte = raw[12 + at];
            at += step;
            if at >= size {
                at -= size;
            }
            a = twice(a ^ byte);
            b ^= byte;
        }
        a = UNDO[usize::from(twice(a) ^ b)];
        raw[to + code] = a;
        raw[to + code + major] = a ^ b;
    }
}

/// A sector's number as the minutes, seconds and frames of its address, in BCD.
fn address(lba: u32) -> [u8; 3] {
    let at = lba + PREGAP;
    let bcd = |v: u32| (((v / 10) << 4) | (v % 10)) as u8;
    [bcd(at / 4500), bcd(at / 75 % 60), bcd(at % 75)]
}

/// The whole sector `lba` of a mode 2 disc around the 2048 bytes `user`, in form 1: the sync, the
/// address, the subheader of data twice, the user data, its checksum and its error correction.
pub fn sector_mode2(lba: u32, user: &[u8]) -> Result<Vec<u8>> {
    ensure!(user.len() == SECTOR, "a sector's user data is {SECTOR:#x} bytes, not {:#x}", user.len());
    ensure!(lba < 100 * 4500 - PREGAP, "the sector {lba} is past the last address a disc has");
    let mut raw = vec![0u8; RAW];
    raw[..12].copy_from_slice(&SYNC);
    // The address does not count in the correction of this mode: it goes in after.
    raw[16..20].copy_from_slice(&SUBHEADER);
    raw[20..24].copy_from_slice(&SUBHEADER);
    raw[24..24 + SECTOR].copy_from_slice(user);
    let edc = raw[16..2072].iter().fold(0u32, |edc, &byte| (edc >> 8) ^ EDC[usize::from(edc as u8 ^ byte)]);
    raw[2072..2076].copy_from_slice(&edc.to_le_bytes());
    parity(&mut raw, 86, 24, 2, 86, 2076);
    parity(&mut raw, 52, 43, 86, 88, 2248);
    raw[12..15].copy_from_slice(&address(lba));
    raw[15] = 2;
    Ok(raw)
}

/// The image `cooked` of 2048-byte sectors as whole sectors of a mode 2 disc, each in form 1
/// ([`sector_mode2`]): what a cue sheet calls `MODE2/2352`.
pub fn raw_mode2(cooked: &[u8]) -> Result<Vec<u8>> {
    ensure!(cooked.len().is_multiple_of(SECTOR), "the image's {:#x} bytes are not whole sectors of {SECTOR:#x}", cooked.len());
    let mut out = Vec::with_capacity(cooked.len() / SECTOR * RAW);
    for (lba, user) in cooked.chunks(SECTOR).enumerate() {
        out.extend(sector_mode2(lba as u32, user)?);
    }
    Ok(out)
}

/// The cue sheet of a disc that is one track of whole mode 2 sectors in the file `name`.
pub fn cue_mode2(name: &str) -> String {
    format!("FILE \"{name}\" BINARY\r\n  TRACK 01 MODE2/2352\r\n    INDEX 01 00:00:00\r\n")
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ra_asm_platform::iso::Iso;

    use super::*;

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    fn word_be(bytes: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    fn volume() -> Volume {
        Volume {
            system_area: vec![0xa5; 0x30],
            system_id: "A SYSTEM".to_owned(),
            volume_id: "A_VOLUME".to_owned(),
            date: Date { year: 2026, month: 12, day: 31, hour: 23, minute: 58, second: 59 },
            xa: false,
            files: vec![
                File::new("SYSTEM.CNF", b"BOOT".to_vec()),
                File::new("DATA/SUB/DEEP.BIN", vec![7; 5000]),
                File::new("DATA/HELLO.TXT", b"hello\n".to_vec()),
                File::new("ART/EMPTY.DAT", Vec::new()),
                File::new("A.BIN", vec![9; SECTOR]),
            ],
        }
    }

    #[test]
    fn the_repository_reader_finds_every_file_that_was_written() {
        let volume = volume();
        let image = write(&volume).unwrap();
        assert_eq!(image.len() % SECTOR, 0);
        assert!(image[..0x30].iter().all(|&b| b == 0xa5) && image[0x30..16 * SECTOR].iter().all(|&b| b == 0));
        let mut iso = Iso::open(Cursor::new(image.clone())).expect("a volume descriptor");
        for file in &volume.files {
            assert_eq!(iso.file(&file.path).as_deref(), Some(&file.bytes[..]), "{}", file.path);
            assert_eq!(iso.file(&format!("\\{};1", file.path.replace('/', "\\"))).as_deref(), Some(&file.bytes[..]));
        }
        let mut found: Vec<String> = iso.files().into_iter().map(|(path, _)| path).collect();
        let mut written: Vec<String> = volume.files.iter().map(|file| file.path.clone()).collect();
        found.sort();
        written.sort();
        assert_eq!(found, written);
        // The files lie in the caller's order after the directories.
        let places: Vec<u32> = volume.files.iter().map(|file| iso.locate(&file.path).unwrap().0).collect();
        assert!(places.windows(2).all(|pair| pair[0] <= pair[1]), "{places:?}");
        assert_eq!(iso.file("DATA"), None, "a directory is no file");
    }

    #[test]
    fn the_descriptor_says_the_volume_in_both_byte_orders() {
        let image = write(&volume()).unwrap();
        let pvd = &image[16 * SECTOR..17 * SECTOR];
        assert_eq!((pvd[0], &pvd[1..6], pvd[6]), (1, &b"CD001"[..], 1));
        assert_eq!(&pvd[8..40], b"A SYSTEM                        ");
        assert_eq!(&pvd[40..72], b"A_VOLUME                        ");
        let sectors = (image.len() / SECTOR) as u32;
        assert_eq!((word(pvd, 80), word_be(pvd, 84)), (sectors, sectors));
        assert_eq!(&pvd[120..132], &[1, 0, 0, 1, 1, 0, 0, 1, 0, 8, 8, 0]);
        assert_eq!(&pvd[813..830], b"2026123123585900\0");
        assert_eq!(&pvd[847..864], b"0000000000000000\0");
        assert_eq!((pvd[881], &pvd[1024..1032]), (1, &[0u8; 8][..]));
        let end = &image[17 * SECTOR..18 * SECTOR];
        assert_eq!((end[0], &end[1..6], end[6]), (0xff, &b"CD001"[..], 1));

        // The root's record: a directory of whole sectors, said twice.
        let root = &pvd[156..190];
        assert_eq!((root[0], root[25], root[32], root[33]), (34, 2, 1, 0));
        assert_eq!((word(root, 2), word_be(root, 6)), (20, 20));
        assert_eq!((word(root, 10), word_be(root, 14)), (SECTOR as u32, SECTOR as u32));
        assert_eq!(&root[18..25], &[126, 12, 31, 23, 58, 59, 0]);

        // The path tables: the root, then ART and DATA under it, then SUB under DATA.
        let size = word(pvd, 132) as usize;
        assert_eq!(size, word_be(pvd, 136) as usize);
        let (little, big) = (word(pvd, 140) as usize, word_be(pvd, 148) as usize);
        assert_eq!((little, big), (18, 19));
        let mut at = 0;
        let mut seen = Vec::new();
        while at < size {
            let (l, m) = (&image[little * SECTOR + at..], &image[big * SECTOR + at..]);
            let len = usize::from(l[0]);
            assert_eq!(l[..2], m[..2]);
            assert_eq!(word(l, 2), word_be(m, 2));
            assert_eq!(u16::from_le_bytes([l[6], l[7]]), u16::from_be_bytes([m[6], m[7]]));
            assert_eq!(l[8..8 + len], m[8..8 + len]);
            seen.push((String::from_utf8_lossy(&l[8..8 + len]).into_owned(), u16::from_le_bytes([l[6], l[7]]), word(l, 2)));
            at += 8 + len + len % 2;
        }
        let names: Vec<(&str, u16)> = seen.iter().map(|(name, parent, _)| (name.as_str(), *parent)).collect();
        assert_eq!(names, [("\0", 1), ("ART", 1), ("DATA", 1), ("SUB", 3)]);
        assert_eq!(seen.iter().map(|(.., lba)| *lba).collect::<Vec<_>>(), [20, 21, 22, 23]);

        // The root's records in the order of their identifiers, each said in both byte orders.
        let mut at = 20 * SECTOR;
        let mut ids = Vec::new();
        while image[at] != 0 {
            let record = &image[at..at + usize::from(image[at])];
            assert_eq!((word(record, 2), word(record, 10)), (word_be(record, 6), word_be(record, 14)));
            assert_eq!(&record[28..32], &[1, 0, 0, 1]);
            ids.push(record[33..33 + usize::from(record[32])].to_vec());
            at += record.len();
        }
        assert_eq!(ids, [&[0][..], &[1], b"A.BIN;1", b"ART", b"DATA", b"SYSTEM.CNF;1"]);
    }

    #[test]
    fn a_directory_of_many_files_keeps_each_record_in_one_sector() {
        let files: Vec<File> = (0..200).map(|n| File::new(&format!("DIR/FILE_NUMBER_{n:03}.BIN"), vec![n as u8; 3])).collect();
        let image = write(&Volume { files: files.clone(), xa: true, ..Volume::default() }).unwrap();
        let mut iso = Iso::open(Cursor::new(image.clone())).expect("a volume descriptor");
        for file in &files {
            assert_eq!(iso.file(&file.path).as_deref(), Some(&file.bytes[..]), "{}", file.path);
        }
        assert_eq!(iso.files().len(), 200);
        // A record of an XA volume ends in the attributes and the mark.
        assert_eq!(&image[16 * SECTOR + 1024..16 * SECTOR + 1032], b"CD-XA001");
        let root = word(&image[16 * SECTOR..], 158) as usize * SECTOR;
        let first = &image[root..root + usize::from(image[root])];
        assert_eq!(first.len(), 34 + XA_SIZE);
        assert_eq!(&first[34..], &[0, 0, 0, 0, 0x8d, 0x55, b'X', b'A', 0, 0, 0, 0, 0, 0]);
        let (lba, _) = iso.locate("DIR/FILE_NUMBER_000.BIN").unwrap();
        assert!(lba > 22, "the directory is more than one sector");
    }

    #[test]
    fn names_the_standard_does_not_have_are_refused() {
        let with = |path: &str| write(&Volume { files: vec![File::new(path, vec![1])], ..Volume::default() });
        for path in ["lower.txt", "A B.TXT", "TWO.DOTS.TXT", "DIR.X/FILE", "", "A//B", "A/B/C/D/E/F/G/H/I"] {
            assert!(with(path).is_err(), "{path:?}");
        }
        assert!(with("A_1/B.C").is_ok());
        let twice = Volume { files: vec![File::new("A", vec![]), File::new("A", vec![])], ..Volume::default() };
        assert!(write(&twice).unwrap_err().to_string().contains("two files"));
        let both = Volume { files: vec![File::new("A", vec![]), File::new("A/B", vec![])], ..Volume::default() };
        assert!(write(&both).unwrap_err().to_string().contains("both a file and a directory"));
        let long = Volume { system_area: vec![0; 16 * SECTOR + 1], ..Volume::default() };
        assert!(write(&long).unwrap_err().to_string().contains("0x8001"));
    }

    #[test]
    fn a_whole_sector_is_the_one_the_repository_seals() {
        let user: Vec<u8> = (0..SECTOR).map(|n| (n * 7 + n / 256) as u8).collect();
        for lba in [0, 16, 74, 4499, 123_456] {
            let raw = sector_mode2(lba, &user).unwrap();
            let mut theirs = ra_asm_platform::disc::made(lba);
            theirs[24..24 + SECTOR].copy_from_slice(&user);
            ra_asm_platform::sector::seal(&mut theirs);
            assert_eq!(raw, theirs, "the sector {lba}");
        }
        assert!(sector_mode2(0, &user[1..]).is_err());
    }

    #[test]
    fn a_raw_image_reads_through_to_the_files() {
        let volume = volume();
        let raw = raw_mode2(&write(&volume).unwrap()).unwrap();
        assert_eq!(raw.len() % RAW, 0);
        let mut iso = Iso::open(Cursor::new(raw)).expect("a raw image");
        assert_eq!(iso.file("DATA/SUB/DEEP.BIN").as_deref(), Some(&vec![7; 5000][..]));
        assert!(raw_mode2(&[0; 100]).is_err());
        assert_eq!(cue_mode2("a.bin"), "FILE \"a.bin\" BINARY\r\n  TRACK 01 MODE2/2352\r\n    INDEX 01 00:00:00\r\n");
    }
}
