//! The `PlayStation 2`'s program and its disc. The program is an ELF file for the Emotion Engine
//! ([`elf`], over [`crate::elf`]): little-endian MIPS, its segments in main RAM past the first
//! MiB, which is the kernel's. The disc ([`pack`]) is an ISO 9660 volume of 2048-byte sectors with
//! `SYSTEM.CNF` in its root, whose `BOOT2` line names the program.
//!
//! The first sixteen sectors of a pressed disc, which hold the console maker's picture, are not
//! made here: they are zeros. The image is for an emulator or a console that starts a disc
//! without them.
//!
//! `SYSTEM.CNF`'s `VER` and `VMODE` lines are written from the public descriptions of the
//! format: the repository's drive reads the `BOOT2` line only.

use anyhow::{Context, Result, ensure};
use ra_asm_format::elf::ps2::{LOAD_ADDRESS, RAM, RAM_SIZE};

use crate::iso::{self, File, Volume};
use crate::{Linked, elf};

/// The name of the file the console reads to find the program.
pub const SYSTEM_CNF: &str = "SYSTEM.CNF";
/// What the volume descriptor of a disc for this console names as its system.
pub const SYSTEM_ID: &str = "PLAYSTATION";
/// The processor flags of the ELF file: those a program built by the console's usual compiler
/// carries, as the repository's fixture `testdata/ps2/hello.elf` does. They name the R5900.
pub const FLAGS: u32 = 0x2092_0025;

/// What [`elf`] writes beside the program.
pub const KIND: elf::Kind = elf::Kind { big_endian: false, machine: elf::MACHINE_MIPS, flags: FLAGS, page: 1 };

/// The ELF file of `linked` for the Emotion Engine. Every segment must lie, with its BSS, in main
/// RAM from `0x00100000` on, and the entry point in the bytes of a segment of code.
pub fn elf(linked: &Linked) -> Result<Vec<u8>> {
    let end = RAM + RAM_SIZE;
    for segment in &linked.segments {
        ensure!(
            segment.address >= LOAD_ADDRESS && segment.end() <= end,
            "the segment's {:#x} bytes at {:#010x} do not fit main RAM past the kernel, {:#x} bytes at {LOAD_ADDRESS:#010x}",
            segment.end() - segment.address,
            segment.address,
            end - LOAD_ADDRESS
        );
    }
    ensure!(
        linked.segments.iter().any(|s| s.execute && (s.address..s.file_end()).contains(&linked.entry)),
        "the entry point {:#010x} is in no segment of code",
        linked.entry
    );
    // Segments that overlap are refused as every packager refuses them.
    linked.image()?;
    elf::write(linked, &KIND)
}

/// The program of an ELF file for the Emotion Engine: the inverse of [`elf`].
pub fn program(file: &[u8]) -> Result<Linked> {
    let (linked, kind) = elf::read(file)?;
    ensure!(
        kind.machine == elf::MACHINE_MIPS && !kind.big_endian,
        "the ELF file is for the machine {} in the {} byte order, not little-endian MIPS",
        kind.machine,
        if kind.big_endian { "big-endian" } else { "little-endian" }
    );
    Ok(linked)
}

/// The television system a disc's `SYSTEM.CNF` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Video {
    #[default]
    Ntsc,
    Pal,
}

/// A disc: the program and what `SYSTEM.CNF` says beside its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ps2Disc {
    /// The name of the program in the root of the disc, as `PROGRAM.ELF`.
    pub boot_name: String,
    /// The program's ELF file.
    pub elf: Vec<u8>,
    /// The program's version, as `1.00`.
    pub version: String,
    pub video: Video,
    pub volume_id: String,
    pub date: iso::Date,
    /// The other files of the disc, after the program in its order.
    pub files: Vec<File>,
}

impl Ps2Disc {
    /// A disc of the ELF file `elf` under `boot_name` alone, version `1.00`.
    pub fn new(boot_name: &str, elf: Vec<u8>) -> Self {
        Self {
            boot_name: boot_name.to_owned(),
            elf,
            version: "1.00".to_owned(),
            video: Video::default(),
            volume_id: String::new(),
            date: iso::Date::default(),
            files: Vec::new(),
        }
    }

    /// The text of the disc's `SYSTEM.CNF`.
    pub fn system_cnf(&self) -> String {
        let video = match self.video {
            Video::Ntsc => "NTSC",
            Video::Pal => "PAL",
        };
        format!("BOOT2 = cdrom0:\\{};1\r\nVER = {}\r\nVMODE = {video}\r\n", self.boot_name, self.version)
    }
}

/// The image of `disc`: 2048-byte sectors, an `.iso`.
pub fn pack(disc: &Ps2Disc) -> Result<Vec<u8>> {
    program(&disc.elf).with_context(|| format!("the program {:?} of the disc", disc.boot_name))?;
    ensure!(
        !disc.boot_name.contains('/') && disc.boot_name != SYSTEM_CNF,
        "the program's name {:?} is not that of a file in the root beside {SYSTEM_CNF}",
        disc.boot_name
    );
    ensure!(
        !disc.version.is_empty() && disc.version.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
        "the version {:?} is not digits and points",
        disc.version
    );
    let mut files = vec![File::new(SYSTEM_CNF, disc.system_cnf().into_bytes()), File::new(&disc.boot_name, disc.elf.clone())];
    files.extend(disc.files.iter().cloned());
    iso::write(&Volume {
        system_area: Vec::new(),
        system_id: SYSTEM_ID.to_owned(),
        volume_id: disc.volume_id.clone(),
        date: disc.date,
        xa: false,
        files,
    })
}

#[cfg(test)]
mod tests {
    use ra_asm_format::elf::{EM_MIPS, ET_EXEC, ElfFile};
    use ra_asm_platform::disc::{Cooked, Disc};
    use ra_asm_platform::iso::Iso;
    use ra_asm_platform::ps2::cdvd::{Cdvd, boot_line};

    use super::*;
    use crate::{Segment, fixture};

    /// A program of our own: bytes that stand for code, and data with BSS after it.
    fn linked() -> Linked {
        Linked {
            entry: 0x0010_0008,
            segments: vec![Segment::code(0x0010_0000, (0..=255).collect()), Segment::data(0x0012_0000, vec![5; 40], 0x1000)],
        }
    }

    #[test]
    fn the_flags_are_the_fixtures_and_name_the_processor() {
        let (program, kind) = elf::read(&fixture("ps2/hello.elf")).unwrap();
        assert_eq!((kind.flags, kind.machine, kind.big_endian), (FLAGS, elf::MACHINE_MIPS, false));
        assert!(program.segments.iter().all(|s| s.address >= LOAD_ADDRESS), "the fixture loads where a program is put");
    }

    #[test]
    fn the_elf_file_reads_back_with_both_readers() {
        let linked = linked();
        let file = elf(&linked).unwrap();
        assert_eq!(program(&file).unwrap(), linked);
        assert_eq!(elf::extent(&file).unwrap(), file.len());
        let read = ElfFile::parse(&file).unwrap();
        assert_eq!((read.wide, read.big_endian, read.kind, read.machine, read.entry), (false, false, ET_EXEC, EM_MIPS, 0x0010_0008));
        assert!(read.mips.as_ref().is_some_and(ra_asm_format::elf::Mips::is_r5900), "{:?}", read.mips);
        let loads: Vec<_> = read.segments.iter().filter(|s| s.is_load()).collect();
        assert_eq!(loads.len(), 2);
    }

    #[test]
    fn a_program_outside_main_ram_is_refused() {
        let low = Linked::flat(0x8_0000, 0x8_0000, vec![0; 16]);
        let err = elf(&low).unwrap_err().to_string();
        assert!(err.contains("0x00080000") && err.contains("0x00100000"), "{err}");
        let big = Linked { entry: 0x10_0000, segments: vec![Segment::data(0x10_0000, vec![0; 16], 0x1f0_0000)] };
        let err = elf(&big).unwrap_err().to_string();
        assert!(err.contains("0x1f00010") && err.contains("0x1f00000"), "{err}");
        assert!(elf(&Linked::flat(0x20_0000, 0x10_0000, vec![0; 16])).unwrap_err().to_string().contains("entry point"));
        let big_endian = elf::write(&linked(), &elf::Kind { big_endian: true, ..KIND }).unwrap();
        assert!(program(&big_endian).is_err());
    }

    #[test]
    fn the_repository_reads_the_disc_back() {
        let mut disc = Ps2Disc::new("PROGRAM.ELF", elf(&linked()).unwrap());
        disc.volume_id = "A_DISC".to_owned();
        disc.video = Video::Pal;
        disc.files.push(File::new("DATA/LEVEL.BIN", vec![3; 5000]));
        let image = pack(&disc).unwrap();
        let cnf = "BOOT2 = cdrom0:\\PROGRAM.ELF;1\r\nVER = 1.00\r\nVMODE = PAL\r\n";
        assert_eq!(disc.system_cnf(), cnf);
        assert_eq!(boot_line(cnf, "BOOT2").as_deref(), Some("PROGRAM.ELF"));

        let path = std::env::temp_dir().join(format!("ra-pack-ps2-{}.iso", std::process::id()));
        std::fs::write(&path, &image).unwrap();
        // The console's drive takes the disc and finds the program its SYSTEM.CNF boots.
        let mut drive = Cdvd::new();
        drive.insert(&path).unwrap();
        assert_eq!(drive.title(), Some("PROGRAM.ELF"));
        let mut read = Disc::open(&path).unwrap();
        assert_eq!(read.sectors() as usize, image.len() / iso::SECTOR);
        assert!((0..16).all(|lba| read.data(lba).unwrap().iter().all(|&b| b == 0)), "the first sectors are not made");
        let mut iso = Iso::open(Cooked::new(read)).ok().expect("a volume descriptor");
        std::fs::remove_file(&path).ok();
        assert_eq!(iso.file("\\SYSTEM.CNF;1").as_deref(), Some(cnf.as_bytes()));
        assert_eq!(iso.file("DATA/LEVEL.BIN").as_deref(), Some(&vec![3; 5000][..]));
        let volume = iso.sector(16).unwrap();
        assert_eq!((&volume[8..19], &volume[40..46]), (&b"PLAYSTATION"[..], &b"A_DISC"[..]));
        // The program comes out of the disc as it went in.
        let name = boot_line(&String::from_utf8(iso.file(SYSTEM_CNF).unwrap()).unwrap(), "BOOT2").unwrap();
        assert_eq!(program(&iso.file(&name).unwrap()).unwrap(), linked());
    }

    #[test]
    fn a_disc_of_no_program_or_a_bad_name_is_refused() {
        let file = elf(&linked()).unwrap();
        assert!(pack(&Ps2Disc::new("PROGRAM.ELF", b"not one".to_vec())).unwrap_err().to_string().contains("PROGRAM.ELF"));
        assert!(pack(&Ps2Disc::new("DIR/PROGRAM.ELF", file.clone())).is_err());
        assert!(pack(&Ps2Disc::new("program.elf", file.clone())).is_err());
        let mut disc = Ps2Disc::new("PROGRAM.ELF", file);
        disc.version = "one".to_owned();
        assert!(pack(&disc).unwrap_err().to_string().contains("version"));
    }
}
