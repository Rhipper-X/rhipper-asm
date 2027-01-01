//! The `GameCube`'s executable, the `DOL`, and its disc image, the `GCM`.
//!
//! A `DOL` ([`pack`], [`unpack`]) is a header of 256 bytes and the sections' bytes after it:
//! seven places for sections of code and eleven for data, each an offset in the file, an address
//! and a size, then the address and the size of the memory the program has cleared, and its entry
//! point. Everything is big-endian. The repository's PowerPC reader takes the same file, and the
//! tests hold this writer to it.
//!
//! A `GCM` ([`pack_disc`], [`unpack_disc`]) is the disc as one file: the disc header (`boot.bin`),
//! the disc header information (`bi2.bin`), the apploader, the main `DOL`, the file table and the
//! files. The apploader is the program the console's boot ROM runs to load the `DOL`; it is the
//! console maker's on a licensed disc and is never made here. The caller gives its bytes, header
//! and all, and they are written as they are; with none the image holds a program nothing loads.
//! A disc's sectors are not scrambled or given checksums here: the image is what a drive hands
//! the console, which an emulator reads as it is.
//!
//! Nothing of this repository reads a `GCM`, so the places of the disc header's and `bi2.bin`'s
//! fields, the file table's layout and what the two "user" numbers of the header mean are written
//! from the public descriptions of the format and checked against nothing but this module's own
//! reader.

use anyhow::{Context, Result, bail, ensure};

use crate::iso::File;
use crate::{Linked, Segment, align_up};

/// The console's main memory at the address programs are linked at: 24 MiB.
pub const RAM: u64 = 0x8000_0000;
pub const RAM_SIZE: u64 = 0x180_0000;
/// The size of a `DOL`'s header, and how many sections of code and of data it has places for.
pub const HEADER_SIZE: usize = 0x100;
pub const CODE_SECTIONS: usize = 7;
pub const DATA_SECTIONS: usize = 11;

const SECTIONS: usize = CODE_SECTIONS + DATA_SECTIONS;
const OFFSETS: usize = 0x00;
const ADDRESSES: usize = 0x48;
const SIZES: usize = 0x90;
const BSS: usize = 0xd8;
const ENTRY: usize = 0xe0;

fn word(bytes: &[u8], at: usize) -> Result<u32> {
    let four = bytes.get(at..at + 4).with_context(|| format!("the file's {:#x} bytes end before the field at {at:#x}", bytes.len()))?;
    Ok(u32::from_be_bytes([four[0], four[1], four[2], four[3]]))
}

fn put(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

/// The `DOL` file of `linked`. Each segment with bytes is a section, of code when it may be run,
/// in the program's order; a section's bytes are filled up to a multiple of four, as the loader
/// copies words. The memory the header has cleared is one range: from the first BSS of any
/// segment to the end of the last. Everything must lie in main RAM and the entry point in a
/// section of code.
pub fn pack(linked: &Linked) -> Result<Vec<u8>> {
    let filled: Vec<&Segment> = linked.segments.iter().filter(|s| !s.bytes.is_empty()).collect();
    let code: Vec<&Segment> = filled.iter().copied().filter(|s| s.execute).collect();
    let data: Vec<&Segment> = filled.iter().copied().filter(|s| !s.execute).collect();
    ensure!(
        code.len() <= CODE_SECTIONS && data.len() <= DATA_SECTIONS,
        "the program has {} segments of code and {} of data, and a DOL has places for {CODE_SECTIONS} and {DATA_SECTIONS}",
        code.len(),
        data.len()
    );
    for segment in &linked.segments {
        ensure!(
            segment.address >= RAM && segment.end() <= RAM + RAM_SIZE,
            "the segment's {:#x} bytes at {:#010x} do not fit main RAM, {RAM_SIZE:#x} bytes at {RAM:#010x}",
            segment.end() - segment.address,
            segment.address
        );
    }
    let mut order = filled.clone();
    order.sort_by_key(|s| s.address);
    for pair in order.windows(2) {
        ensure!(
            pair[0].file_end() <= pair[1].address,
            "the segment at {:#x} ({:#x} bytes) runs into the segment at {:#x}",
            pair[0].address,
            pair[0].bytes.len(),
            pair[1].address
        );
    }
    ensure!(
        code.iter().any(|s| (s.address..s.file_end()).contains(&linked.entry)),
        "the entry point {:#010x} is in no section of code",
        linked.entry
    );
    let cleared = linked.segments.iter().filter(|s| s.bss != 0);
    let bss = match (cleared.clone().map(Segment::file_end).min(), cleared.map(Segment::end).max()) {
        (Some(start), Some(end)) => (start as u32, (end - start) as u32),
        _ => (0, 0),
    };

    let mut out = vec![0u8; HEADER_SIZE];
    let slots = code.iter().enumerate().chain(data.iter().enumerate().map(|(n, s)| (CODE_SECTIONS + n, s)));
    for (slot, segment) in slots {
        let size = align_up(segment.bytes.len(), 4);
        let offset = out.len() as u32;
        put(&mut out, OFFSETS + 4 * slot, offset);
        put(&mut out, ADDRESSES + 4 * slot, segment.address as u32);
        put(&mut out, SIZES + 4 * slot, size as u32);
        out.extend_from_slice(&segment.bytes);
        out.resize(align_up(out.len(), 4), 0);
    }
    put(&mut out, BSS, bss.0);
    put(&mut out, BSS + 4, bss.1);
    put(&mut out, ENTRY, linked.entry as u32);
    Ok(out)
}

/// Takes the `DOL` file `file` apart: the inverse of [`pack`]. Each section comes back as a
/// segment, its filling with it, and the memory the header has cleared as a segment of BSS alone.
pub fn unpack(file: &[u8]) -> Result<Linked> {
    ensure!(file.len() >= HEADER_SIZE, "the file's {:#x} bytes are less than a DOL's {HEADER_SIZE:#x}-byte header", file.len());
    let mut segments = Vec::new();
    for slot in 0..SECTIONS {
        let (offset, address, size) = (word(file, OFFSETS + 4 * slot)?, word(file, ADDRESSES + 4 * slot)?, word(file, SIZES + 4 * slot)?);
        if size == 0 {
            continue;
        }
        let (from, to) = (offset as usize, offset as usize + size as usize);
        ensure!(
            from >= HEADER_SIZE && to <= file.len(),
            "the section {slot}'s {size:#x} bytes at offset {offset:#x} are not in the file's {:#x}",
            file.len()
        );
        let bytes = file[from..to].to_vec();
        segments.push(if slot < CODE_SECTIONS { Segment::code(address.into(), bytes) } else { Segment::data(address.into(), bytes, 0) });
    }
    let (bss, bss_size, entry) = (word(file, BSS)?, word(file, BSS + 4)?, u64::from(word(file, ENTRY)?));
    ensure!(
        segments.iter().any(|s| s.execute && (s.address..s.file_end()).contains(&entry)),
        "the entry point {entry:#010x} is in no section of code"
    );
    if bss_size != 0 {
        segments.push(Segment::data(bss.into(), Vec::new(), bss_size.into()));
    }
    Ok(Linked { entry, segments })
}

/// The size of the disc header, `boot.bin`, and of the disc header information, `bi2.bin`, after
/// it; the apploader follows them.
pub const BOOT_SIZE: usize = 0x440;
pub const BI2_SIZE: usize = 0x2000;
pub const APPLOADER: usize = BOOT_SIZE + BI2_SIZE;
/// The word at `0x1c` of the disc header of every disc for this console.
pub const DISC_MAGIC: u32 = 0xc233_9f3d;
/// The bytes of a disc: what an image is no longer than.
pub const DISC_SIZE: usize = 1_459_978_240;

const NAME: (usize, usize) = (0x20, 0x3e0);
const DEBUG_MONITOR: usize = 0x400;
const DOL_OFFSET: usize = 0x420;
const FST_OFFSET: usize = 0x424;
const FST_SIZE: usize = 0x428;
const FST_MAX: usize = 0x42c;
const USER_POSITION: usize = 0x430;
const USER_LENGTH: usize = 0x434;
/// The boundary the `DOL` and the file table start at, and the one a file starts at.
const PART_ALIGN: usize = 0x100;
const FILE_ALIGN: usize = 0x20;
const ENTRY_SIZE: usize = 12;

/// What the disc header says of the disc.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiscId {
    /// Four characters: the console, two of the program and the region.
    pub game_code: String,
    /// Two characters.
    pub maker_code: String,
    /// Which disc of a set this is, from zero.
    pub disc_number: u8,
    pub version: u8,
    /// Whether sound is streamed off the disc, and the size of the buffer for it.
    pub audio_streaming: u8,
    pub stream_buffer: u8,
    /// The program's name, 991 characters at most.
    pub name: String,
    /// Where a debug monitor is on the disc and where it loads; zeros on a disc without one.
    pub debug_monitor: (u32, u32),
}

/// The fields of `bi2.bin`, each a word in the order they are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bi2 {
    pub debug_monitor_size: u32,
    pub simulated_memory_size: u32,
    pub argument_offset: u32,
    pub debug_flag: u32,
    pub track_location: u32,
    pub track_size: u32,
    pub country_code: u32,
}

impl Bi2 {
    fn words(self) -> [u32; 7] {
        [
            self.debug_monitor_size,
            self.simulated_memory_size,
            self.argument_offset,
            self.debug_flag,
            self.track_location,
            self.track_size,
            self.country_code,
        ]
    }
}

/// A disc.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Gcm {
    pub id: DiscId,
    pub bi2: Bi2,
    /// The apploader with its own header, as the caller has it; its slot starts at `0x2440`.
    pub apploader: Vec<u8>,
    /// The main `DOL` file.
    pub dol: Vec<u8>,
    /// The files, each at its path from the root, the directories parted by `/`. In the image
    /// they are in the file table's order: a directory's names without regard to case.
    pub files: Vec<File>,
}

/// The file table being made: its entries, three words each, and the names after them.
#[derive(Default)]
struct Table {
    entries: Vec<[u32; 3]>,
    names: Vec<u8>,
}

impl Table {
    fn name(&mut self, name: &str) -> u32 {
        let at = self.names.len() as u32;
        self.names.extend_from_slice(name.as_bytes());
        self.names.push(0);
        at
    }

    /// Adds the entries of `items`, which share a directory `depth` names down, that is the entry
    /// `parent`. Each item is a path's names, the file's place in the image and its size.
    fn walk(&mut self, items: &[(Vec<&str>, u32, u32)], depth: usize, parent: u32) -> Result<()> {
        let mut at = 0;
        while at < items.len() {
            let name = items[at].0[depth];
            let group = items[at..].iter().take_while(|item| item.0[depth] == name).count();
            let group = &items[at..at + group];
            at += group.len();
            let files = group.iter().filter(|item| item.0.len() == depth + 1).count();
            ensure!(
                files == 0 || group.len() == 1,
                "the disc has two files {:?}, or a file and a directory of that name",
                group[0].0.join("/")
            );
            let name_at = self.name(name);
            if files == 1 {
                self.entries.push([name_at, group[0].1, group[0].2]);
            } else {
                let index = self.entries.len();
                self.entries.push([0x0100_0000 | name_at, parent, 0]);
                self.walk(group, depth + 1, index as u32)?;
                self.entries[index][2] = self.entries.len() as u32;
            }
        }
        Ok(())
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out: Vec<u8> = self.entries.iter().flatten().flat_map(|word| word.to_be_bytes()).collect();
        out.extend_from_slice(&self.names);
        out
    }
}

/// The image of `gcm`. It ends with its last file: a disc's filling after it is not written.
pub fn pack_disc(gcm: &Gcm) -> Result<Vec<u8>> {
    let id = &gcm.id;
    let ascii = |text: &str| text.bytes().all(|b| (0x20..0x7f).contains(&b));
    ensure!(id.game_code.len() == 4 && ascii(&id.game_code), "the game code {:?} is not four characters of printable ASCII", id.game_code);
    ensure!(
        id.maker_code.len() == 2 && ascii(&id.maker_code),
        "the maker code {:?} is not two characters of printable ASCII",
        id.maker_code
    );
    ensure!(id.name.len() < NAME.1 && ascii(&id.name), "the name is not printable ASCII of less than {:#x} characters", NAME.1);
    unpack(&gcm.dol).context("the disc's main DOL")?;

    // The files in the table's order: a directory's names without regard to case.
    let mut paths = Vec::new();
    for (n, file) in gcm.files.iter().enumerate() {
        let names: Vec<&str> = file.path.split('/').collect();
        ensure!(
            names.iter().all(|name| !name.is_empty() && ascii(name)),
            "the path {:?} has a name that is empty or not printable ASCII",
            file.path
        );
        let key: Vec<(String, &str)> = names.iter().map(|name| (name.to_ascii_uppercase(), *name)).collect();
        paths.push((key, names, n));
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));

    // The sizes of the table do not hang on where the files lie: it is made twice.
    let table = |places: &[u32]| -> Result<Vec<u8>> {
        let items: Vec<(Vec<&str>, u32, u32)> =
            paths.iter().zip(places).map(|((_, names, n), place)| (names.clone(), *place, gcm.files[*n].bytes.len() as u32)).collect();
        let mut table = Table::default();
        table.entries.push([0x0100_0000, 0, 0]);
        table.walk(&items, 0, 0)?;
        table.entries[0][2] = table.entries.len() as u32;
        Ok(table.bytes())
    };
    let dol_at = align_up(APPLOADER + gcm.apploader.len(), PART_ALIGN);
    let fst_at = align_up(dol_at + gcm.dol.len(), PART_ALIGN);
    let fst_size = table(&vec![0; paths.len()])?.len();
    let mut at = fst_at + fst_size;
    let mut places = Vec::new();
    for (.., n) in &paths {
        at = align_up(at, FILE_ALIGN);
        places.push(at as u32);
        at += gcm.files[*n].bytes.len();
    }
    ensure!(at <= DISC_SIZE, "the image is {at:#x} bytes, more than the {DISC_SIZE:#x} of a disc");
    let user = places.first().map_or(at, |&place| place as usize);

    let mut out = vec![0u8; at];
    out[..4].copy_from_slice(id.game_code.as_bytes());
    out[4..6].copy_from_slice(id.maker_code.as_bytes());
    out[6..10].copy_from_slice(&[id.disc_number, id.version, id.audio_streaming, id.stream_buffer]);
    put(&mut out, 0x1c, DISC_MAGIC);
    out[NAME.0..NAME.0 + id.name.len()].copy_from_slice(id.name.as_bytes());
    put(&mut out, DEBUG_MONITOR, id.debug_monitor.0);
    put(&mut out, DEBUG_MONITOR + 4, id.debug_monitor.1);
    put(&mut out, DOL_OFFSET, dol_at as u32);
    put(&mut out, FST_OFFSET, fst_at as u32);
    put(&mut out, FST_SIZE, fst_size as u32);
    put(&mut out, FST_MAX, fst_size as u32);
    put(&mut out, USER_POSITION, user as u32);
    put(&mut out, USER_LENGTH, (at - user) as u32);
    for (n, word) in gcm.bi2.words().into_iter().enumerate() {
        put(&mut out, BOOT_SIZE + 4 * n, word);
    }
    out[APPLOADER..APPLOADER + gcm.apploader.len()].copy_from_slice(&gcm.apploader);
    out[dol_at..dol_at + gcm.dol.len()].copy_from_slice(&gcm.dol);
    let fst = table(&places)?;
    out[fst_at..fst_at + fst.len()].copy_from_slice(&fst);
    for ((.., n), place) in paths.iter().zip(places) {
        let bytes = &gcm.files[*n].bytes;
        out[place as usize..place as usize + bytes.len()].copy_from_slice(bytes);
    }
    Ok(out)
}

/// The bytes a `DOL` at the start of `bytes` is: its header and the end of its last section.
fn dol_extent(bytes: &[u8]) -> Result<usize> {
    let mut end = HEADER_SIZE;
    for slot in 0..SECTIONS {
        end = end.max(word(bytes, OFFSETS + 4 * slot)? as usize + word(bytes, SIZES + 4 * slot)? as usize);
    }
    ensure!(end <= bytes.len(), "the DOL's sections end at {end:#x}, past the image's {:#x} bytes from its start", bytes.len());
    Ok(end)
}

/// Takes the image `image` apart: the inverse of [`pack_disc`]. The apploader comes back as the
/// bytes of its slot up to the main `DOL`, the filling before that with it, and the files in the
/// file table's order.
pub fn unpack_disc(image: &[u8]) -> Result<Gcm> {
    ensure!(image.len() >= APPLOADER, "the image's {:#x} bytes are less than the {APPLOADER:#x} before the apploader", image.len());
    ensure!(word(image, 0x1c)? == DISC_MAGIC, "the image has {:#010x} at 0x1c, not the {DISC_MAGIC:#010x} of a disc", word(image, 0x1c)?);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_end_matches('\0').to_owned();
    let id = DiscId {
        game_code: text(&image[..4]),
        maker_code: text(&image[4..6]),
        disc_number: image[6],
        version: image[7],
        audio_streaming: image[8],
        stream_buffer: image[9],
        name: text(&image[NAME.0..NAME.0 + NAME.1]),
        debug_monitor: (word(image, DEBUG_MONITOR)?, word(image, DEBUG_MONITOR + 4)?),
    };
    let b = |n: usize| word(image, BOOT_SIZE + 4 * n);
    let bi2 = Bi2 {
        debug_monitor_size: b(0)?,
        simulated_memory_size: b(1)?,
        argument_offset: b(2)?,
        debug_flag: b(3)?,
        track_location: b(4)?,
        track_size: b(5)?,
        country_code: b(6)?,
    };
    let (dol_at, fst_at, fst_size) =
        (word(image, DOL_OFFSET)? as usize, word(image, FST_OFFSET)? as usize, word(image, FST_SIZE)? as usize);
    ensure!(
        dol_at >= APPLOADER && dol_at <= image.len() && fst_at <= image.len() && fst_size <= image.len() - fst_at && fst_size >= ENTRY_SIZE,
        "the DOL at {dol_at:#x} or the file table's {fst_size:#x} bytes at {fst_at:#x} are not in the image's {:#x}",
        image.len()
    );
    let dol = image[dol_at..dol_at + dol_extent(&image[dol_at..])?].to_vec();
    let fst = &image[fst_at..fst_at + fst_size];
    let count = word(fst, 8)? as usize;
    ensure!(count >= 1 && count * ENTRY_SIZE <= fst.len(), "the file table says {count} entries, more than its {fst_size:#x} bytes hold");
    let names = &fst[count * ENTRY_SIZE..];
    let mut files = Vec::new();
    // The directories the entry being read is in: each one's path and the entry after its last.
    let mut inside: Vec<(String, usize)> = Vec::new();
    for n in 1..count {
        while inside.last().is_some_and(|(_, end)| *end <= n) {
            inside.pop();
        }
        let (first, second, third) = (word(fst, n * ENTRY_SIZE)?, word(fst, n * ENTRY_SIZE + 4)?, word(fst, n * ENTRY_SIZE + 8)?);
        let name = names.get((first & 0xff_ffff) as usize..).context("a name of the file table is outside it")?;
        let name = String::from_utf8_lossy(&name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())]).into_owned();
        let path = inside.last().map_or(name.clone(), |(dir, _)| format!("{dir}/{name}"));
        if first >> 24 == 0 {
            let bytes = image.get(second as usize..second as usize + third as usize);
            let bytes = bytes.with_context(|| format!("the file {path:?} ({third:#x} bytes at {second:#x}) is not in the image"))?;
            files.push(File::new(&path, bytes.to_vec()));
        } else {
            let end = third as usize;
            if end <= n || end > count {
                bail!("the directory {path:?} of the file table ends at the entry {end}, and is the entry {n} of {count}");
            }
            inside.push((path, end));
        }
    }
    Ok(Gcm { id, bi2, apploader: image[APPLOADER..dol_at].to_vec(), dol, files })
}

#[cfg(test)]
mod tests {
    use ra_asm_ppc::run::Program;

    use super::*;
    use crate::fixture;

    fn linked() -> Linked {
        Linked {
            entry: 0x8000_3104,
            segments: vec![
                Segment::code(0x8000_3100, (0..=254).collect()),
                Segment::data(0x8000_5000, vec![5; 40], 0x100),
                Segment::code(0x8000_4000, vec![0x60; 16]),
                Segment::data(0x8000_6000, vec![6; 8], 0x800),
            ],
        }
    }

    #[test]
    fn the_repository_reads_the_dol_that_was_written() {
        let linked = linked();
        let file = pack(&linked).unwrap();
        // The header: code in the first places, data from the eighth, each offset after the last.
        assert_eq!((word(&file, 0).unwrap(), word(&file, 4).unwrap(), word(&file, 8).unwrap()), (0x100, 0x200, 0));
        assert_eq!((word(&file, 0x1c).unwrap(), word(&file, 0x20).unwrap()), (0x210, 0x238));
        assert_eq!((word(&file, 0x48).unwrap(), word(&file, 0x4c).unwrap()), (0x8000_3100, 0x8000_4000));
        assert_eq!((word(&file, 0x64).unwrap(), word(&file, 0x68).unwrap()), (0x8000_5000, 0x8000_6000));
        assert_eq!((word(&file, 0x90).unwrap(), word(&file, 0x94).unwrap()), (0x100, 16), "a size is a multiple of four");
        assert_eq!((word(&file, 0xac).unwrap(), word(&file, 0xb0).unwrap()), (40, 8));
        assert_eq!(
            (word(&file, 0xd8).unwrap(), word(&file, 0xdc).unwrap(), word(&file, 0xe0).unwrap()),
            (0x8000_5028, 0x17e0, 0x8000_3104)
        );
        assert!(file[0xe4..0x100].iter().all(|&b| b == 0));
        assert_eq!(file.len(), 0x240);

        let program = Program::dol(&file).unwrap();
        assert_eq!(program.entry, 0x8000_3104);
        let sections: Vec<(u64, usize, u64, bool)> =
            program.segments.iter().map(|s| (s.address, s.bytes.len(), s.size, s.executable)).collect();
        assert_eq!(
            sections,
            [
                (0x8000_3100, 0x100, 0x100, true),
                (0x8000_4000, 16, 16, true),
                (0x8000_5000, 40, 40, false),
                (0x8000_6000, 8, 8, false),
                (0x8000_5028, 0, 0x17e0, false)
            ]
        );
        assert_eq!(&program.segments[0].bytes[..255], &linked.segments[0].bytes[..]);
        assert_eq!(Program::parse(&file).unwrap().entry, 0x8000_3104, "the reader knows the file for a DOL by its header");

        let back = unpack(&file).unwrap();
        assert_eq!((back.entry, back.segments.len()), (0x8000_3104, 5));
        assert_eq!(pack(&back).unwrap(), file);
    }

    #[test]
    fn the_fixture_comes_apart_and_packs_to_the_same_bytes() {
        let file = fixture("ppc/gc.dol");
        let linked = unpack(&file).unwrap();
        assert_eq!(linked.entry, Program::dol(&file).unwrap().entry);
        assert_eq!(pack(&linked).unwrap(), file);
    }

    #[test]
    fn a_program_a_dol_cannot_say_is_refused() {
        let many = Linked { entry: RAM, segments: (0..8).map(|n| Segment::code(RAM + 0x100 * n, vec![0; 4])).collect() };
        let err = pack(&many).unwrap_err().to_string();
        assert!(err.contains("8 segments of code") && err.contains('7'), "{err}");
        let outside = Linked { entry: RAM, segments: vec![Segment::data(RAM, vec![0; 16], RAM_SIZE)] };
        assert!(pack(&outside).unwrap_err().to_string().contains("0x1800010"));
        assert!(pack(&Linked::flat(0x1000, 0x1000, vec![0; 4])).is_err(), "an address that is not the console's");
        let data = Linked { entry: RAM, segments: vec![Segment::data(RAM, vec![0; 16], 0)] };
        assert!(pack(&data).unwrap_err().to_string().contains("entry point"));
        let over = Linked { entry: RAM, segments: vec![Segment::code(RAM, vec![0; 16]), Segment::data(RAM + 8, vec![0; 16], 0)] };
        assert!(pack(&over).unwrap_err().to_string().contains("runs into"));
        assert!(unpack(&[0; 0x80]).is_err());
        let mut cut = pack(&linked()).unwrap();
        cut.truncate(0x230);
        assert!(unpack(&cut).unwrap_err().to_string().contains("0x230"));
    }

    fn gcm() -> Gcm {
        Gcm {
            id: DiscId {
                game_code: "RATE".to_owned(),
                maker_code: "ZZ".to_owned(),
                disc_number: 1,
                version: 2,
                audio_streaming: 1,
                stream_buffer: 10,
                name: "A TEST DISC".to_owned(),
                debug_monitor: (0x1234, 0x8130_0000),
            },
            bi2: Bi2 {
                debug_monitor_size: 1,
                simulated_memory_size: 0x180_0000,
                argument_offset: 3,
                debug_flag: 4,
                track_location: 5,
                track_size: 6,
                country_code: 1,
            },
            // Bytes that stand for the caller's apploader.
            apploader: (0..0x123).map(|n| (n % 253) as u8).collect(),
            dol: pack(&linked()).unwrap(),
            files: vec![
                File::new("opening.bnr", vec![1; 100]),
                File::new("data/level/two.bin", vec![2; 33]),
                File::new("Data/one.bin", vec![3; 7]),
                File::new("data/level/One.bin", Vec::new()),
                File::new("audio/song.adp", vec![4; 0x41]),
            ],
        }
    }

    #[test]
    fn every_part_of_the_disc_is_where_its_header_says() {
        let gcm = gcm();
        let image = pack_disc(&gcm).unwrap();
        let w = |at: usize| word(&image, at).unwrap();
        assert_eq!((&image[..4], &image[4..6], &image[6..10]), (&b"RATE"[..], &b"ZZ"[..], &[1, 2, 1, 10][..]));
        assert!(image[10..0x1c].iter().all(|&b| b == 0));
        assert_eq!(w(0x1c), 0xc233_9f3d);
        assert_eq!(&image[0x20..0x2c], b"A TEST DISC\0");
        assert!(image[0x2c..0x400].iter().all(|&b| b == 0));
        assert_eq!((w(0x400), w(0x404)), (0x1234, 0x8130_0000));
        assert!(image[0x408..0x420].iter().chain(&image[0x438..0x440]).all(|&b| b == 0));
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7].map(|n| w(0x440 + 4 * n)), [1, 0x180_0000, 3, 4, 5, 6, 1, 0]);
        assert!(image[0x460..0x2440].iter().all(|&b| b == 0));
        assert_eq!(&image[0x2440..0x2440 + 0x123], &gcm.apploader[..]);

        let (dol_at, fst_at, fst_size) = (w(0x420) as usize, w(0x424) as usize, w(0x428) as usize);
        assert_eq!((dol_at, fst_at), (0x2600, 0x2900));
        assert_eq!(&image[dol_at..dol_at + gcm.dol.len()], &gcm.dol[..]);
        assert_eq!(Program::dol(&image[dol_at..]).unwrap().entry, 0x8000_3104, "the main DOL reads from its place in the image");
        assert_eq!(w(0x42c) as usize, fst_size);

        // The file table, read here by its layout: the root, then each directory's entries after
        // it, a directory's last word the entry after its last.
        let entry = |n: usize| [0, 4, 8].map(|at| w(fst_at + 12 * n + at));
        let count = entry(0)[2] as usize;
        assert_eq!((entry(0)[0], entry(0)[1], count), (0x0100_0000, 0, 10));
        let names = &image[fst_at + 12 * count..fst_at + fst_size];
        let name = |n: usize| {
            let from = &names[(entry(n)[0] & 0xff_ffff) as usize..];
            std::str::from_utf8(&from[..from.iter().position(|&b| b == 0).unwrap()]).unwrap()
        };
        let listed: Vec<(&str, u32)> = (1..count).map(|n| (name(n), entry(n)[0] >> 24)).collect();
        assert_eq!(
            listed,
            [
                ("audio", 1),
                ("song.adp", 0),
                ("Data", 1),
                ("one.bin", 0),
                ("data", 1),
                ("level", 1),
                ("One.bin", 0),
                ("two.bin", 0),
                ("opening.bnr", 0)
            ]
        );
        assert_eq!((entry(1)[1], entry(1)[2]), (0, 3), "audio is under the root and ends before the entry 3");
        assert_eq!((entry(3)[1], entry(3)[2]), (0, 5));
        assert_eq!((entry(5)[1], entry(5)[2]), (0, 9));
        assert_eq!((entry(6)[1], entry(6)[2]), (5, 9), "level is under data");
        let song = entry(2);
        assert_eq!((song[1] as usize % 0x20, song[2]), (0, 0x41));
        assert_eq!(&image[song[1] as usize..][..0x41], &[4; 0x41][..]);
        assert_eq!(song[1] as usize, align_up(fst_at + fst_size, 0x20), "the files follow the table");
        assert_eq!((w(0x430), w(0x434) as usize), (song[1], image.len() - song[1] as usize));
        let banner = entry(9);
        assert_eq!((banner[1] as usize + banner[2] as usize, banner[2]), (image.len(), 100), "the image ends with its last file");

        let back = unpack_disc(&image).unwrap();
        assert_eq!((&back.id, &back.bi2, &back.dol), (&gcm.id, &gcm.bi2, &gcm.dol));
        assert_eq!(&back.apploader[..0x123], &gcm.apploader[..]);
        assert!(back.apploader[0x123..].iter().all(|&b| b == 0));
        let mut paths: Vec<(&str, &[u8])> = back.files.iter().map(|f| (f.path.as_str(), &f.bytes[..])).collect();
        let mut given: Vec<(&str, &[u8])> = gcm.files.iter().map(|f| (f.path.as_str(), &f.bytes[..])).collect();
        paths.sort_unstable();
        given.sort_unstable();
        assert_eq!(paths, given);
        assert_eq!(pack_disc(&back).unwrap(), image);
    }

    #[test]
    fn a_disc_without_files_or_an_apploader_is_its_header_and_its_program() {
        let gcm = Gcm { apploader: Vec::new(), files: Vec::new(), ..gcm() };
        let image = pack_disc(&gcm).unwrap();
        assert_eq!(word(&image, 0x420).unwrap(), 0x2500);
        assert_eq!((word(&image, 0x428).unwrap(), word(&image, 0x434).unwrap()), (12, 0));
        assert_eq!(unpack_disc(&image).unwrap().files, []);
    }

    #[test]
    fn a_disc_the_header_cannot_say_is_refused() {
        let with = |change: fn(&mut Gcm)| {
            let mut gcm = gcm();
            change(&mut gcm);
            pack_disc(&gcm).map(|_| ()).map_err(|err| format!("{err:#}"))
        };
        assert!(with(|g| g.id.game_code = "RAT".to_owned()).unwrap_err().contains("game code"));
        assert!(with(|g| g.id.maker_code = "ZZZ".to_owned()).unwrap_err().contains("maker code"));
        assert!(with(|g| g.dol = vec![0; 0x100]).unwrap_err().contains("main DOL"));
        assert!(with(|g| g.files.push(File::new("data/one.bin/x", vec![]))).is_ok(), "names differ by case");
        assert!(with(|g| g.files.push(File::new("Data/one.bin", vec![]))).unwrap_err().contains("two files"));
        assert!(with(|g| g.files.push(File::new("opening.bnr/x", vec![]))).unwrap_err().contains("two files"));
        assert!(with(|g| g.files.push(File::new("a//b", vec![]))).unwrap_err().contains("empty"));
        let mut image = pack_disc(&gcm()).unwrap();
        image[0x1c] = 0;
        assert!(unpack_disc(&image).is_err());
        assert!(unpack_disc(&[0; 0x100]).is_err());
    }
}
