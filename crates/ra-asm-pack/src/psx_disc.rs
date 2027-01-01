//! The `PlayStation`'s disc around an executable: an ISO 9660 volume of the CD-ROM XA kind in
//! whole 2352-byte mode 2 sectors, with `SYSTEM.CNF` in its root, whose `BOOT` line names the
//! `PS-X EXE` the BIOS loads ([`crate::psx`] makes that file).
//!
//! The first sixteen sectors of a disc, which on a pressed one hold the licence text and the
//! picture shown with it, are not made here: they are zeros. So is everything a drive checks
//! outside the sectors' data. The image is for an emulator or a console that starts a disc
//! without those.
//!
//! `SYSTEM.CNF`'s `TCB`, `EVENT` and `STACK` lines, and the XA fields of the volume, are written
//! from the public descriptions of the format: the repository's readers look at the `BOOT` line
//! and the files only.

use anyhow::{Context, Result, ensure};
use ra_asm_format::psx::PsxExe;

use crate::iso::{self, File, Volume};

/// The name of the file the BIOS reads to find the program.
pub const SYSTEM_CNF: &str = "SYSTEM.CNF";
/// What the volume descriptor of a disc for this console names as its system.
pub const SYSTEM_ID: &str = "PLAYSTATION";

/// A disc: the program and what `SYSTEM.CNF` says beside its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsDisc {
    /// The name of the executable in the root of the disc, as `PROGRAM.EXE`.
    pub boot_name: String,
    /// The `PS-X EXE` file.
    pub exe: Vec<u8>,
    /// How many threads and events the kernel makes room for, and where the stack starts.
    pub tcb: u32,
    pub event: u32,
    pub stack: u32,
    pub volume_id: String,
    pub date: iso::Date,
    /// The other files of the disc, after the program in its order.
    pub files: Vec<File>,
}

impl PsDisc {
    /// A disc of the executable `exe` under `boot_name` alone, with the kernel's own numbers: 4
    /// threads, 16 events and the stack at `0x801fff00`.
    pub fn new(boot_name: &str, exe: Vec<u8>) -> Self {
        Self {
            boot_name: boot_name.to_owned(),
            exe,
            tcb: 4,
            event: 0x10,
            stack: 0x801f_ff00,
            volume_id: String::new(),
            date: iso::Date::default(),
            files: Vec::new(),
        }
    }

    /// The text of the disc's `SYSTEM.CNF`. Its numbers are in hexadecimal.
    pub fn system_cnf(&self) -> String {
        format!("BOOT = cdrom:\\{};1\r\nTCB = {:X}\r\nEVENT = {:X}\r\nSTACK = {:08X}\r\n", self.boot_name, self.tcb, self.event, self.stack)
    }

    /// The disc's volume, before it is written.
    fn volume(&self) -> Result<Volume> {
        PsxExe::parse(&self.exe).with_context(|| format!("the program {:?} of the disc", self.boot_name))?;
        ensure!(
            !self.boot_name.contains('/') && self.boot_name != SYSTEM_CNF,
            "the program's name {:?} is not that of a file in the root beside {SYSTEM_CNF}",
            self.boot_name
        );
        let mut files = vec![File::new(SYSTEM_CNF, self.system_cnf().into_bytes()), File::new(&self.boot_name, self.exe.clone())];
        files.extend(self.files.iter().cloned());
        Ok(Volume {
            system_area: Vec::new(),
            system_id: SYSTEM_ID.to_owned(),
            volume_id: self.volume_id.clone(),
            date: self.date,
            xa: true,
            files,
        })
    }
}

/// The image of `disc` as whole sectors: the `.bin` of a cue sheet's `MODE2/2352` track
/// ([`iso::cue_mode2`] writes the sheet).
pub fn pack(disc: &PsDisc) -> Result<Vec<u8>> {
    iso::raw_mode2(&iso::write(&disc.volume()?)?)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ra_asm_platform::disc::{Cooked, Disc, RAW};
    use ra_asm_platform::host::Directory;
    use ra_asm_platform::iso::Iso;

    use super::*;
    use crate::psx::{self, PsExe};
    use crate::{Linked, Segment};

    /// A program of our own: bytes that stand for code, and some data with BSS after it.
    fn exe() -> Vec<u8> {
        let program = Linked {
            entry: 0x8001_0000,
            segments: vec![Segment::code(0x8001_0000, (0..=255).collect()), Segment::data(0x8001_0a00, vec![5; 40], 0x100)],
        };
        psx::pack(&PsExe { program, stack: (0x801f_fff0, 0), ..PsExe::default() }).unwrap()
    }

    /// The image in a file of its own, which the repository's disc reader opens by its path.
    fn on_disk(name: &str, image: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("ra-pack-{name}-{}.bin", std::process::id()));
        std::fs::write(&path, image).unwrap();
        path
    }

    #[test]
    fn the_repository_reads_the_disc_back() {
        let mut disc = PsDisc::new("PROGRAM.EXE", exe());
        disc.volume_id = "A_DISC".to_owned();
        disc.files.push(File::new("DATA/LEVEL.BIN", vec![3; 5000]));
        let image = pack(&disc).unwrap();
        assert_eq!(image.len() % RAW, 0);
        let cnf = "BOOT = cdrom:\\PROGRAM.EXE;1\r\nTCB = 4\r\nEVENT = 10\r\nSTACK = 801FFF00\r\n";
        assert_eq!(disc.system_cnf(), cnf);

        let path = on_disk("psx", &image);
        let mut read = Disc::open(&path).unwrap();
        assert_eq!(read.sectors() as usize, image.len() / RAW);
        assert_eq!((read.tracks().len(), read.tracks()[0].audio), (1, false));
        for lba in 0..read.sectors() {
            // Each sector is a whole mode 2 one that the repository's own sealing leaves as it is.
            let raw = read.raw(lba).unwrap();
            assert_eq!(raw, image[lba as usize * RAW..][..RAW]);
            let mut sealed = raw.clone();
            ra_asm_platform::sector::seal(&mut sealed);
            assert_eq!((raw[15], &raw[12..15]), (2, &ra_asm_platform::disc::address(lba)[..]));
            assert_eq!(raw, sealed, "the sector {lba}");
            if lba < 16 {
                assert!(raw[24..24 + 2048].iter().all(|&b| b == 0), "the licence sectors are not made");
            }
        }
        let mut iso = Iso::open(Cooked::new(read)).ok().expect("a volume descriptor");
        assert_eq!(iso.file("\\SYSTEM.CNF;1").as_deref(), Some(cnf.as_bytes()));
        assert_eq!(iso.file("PROGRAM.EXE").as_deref(), Some(&disc.exe[..]));
        assert_eq!(iso.file("DATA/LEVEL.BIN").as_deref(), Some(&vec![3; 5000][..]));
        assert_eq!(iso.files_opening_with(b"PS-X EXE", 1 << 20), [("PROGRAM.EXE".to_owned(), disc.exe.clone())]);
        let volume = iso.sector(16).unwrap();
        assert_eq!((&volume[8..19], &volume[40..46], &volume[1024..1032]), (&b"PLAYSTATION"[..], &b"A_DISC"[..], &b"CD-XA001"[..]));

        // The console's file layer names the disc by the program its SYSTEM.CNF boots.
        assert_eq!(Directory::new(Some(path.clone()), None).title(), "PROGRAM.EXE");
        std::fs::remove_file(&path).ok();

        // The program comes back out as it went in.
        let back = psx::unpack(&Iso::open(Cursor::new(image)).ok().unwrap().file("PROGRAM.EXE").unwrap()).unwrap();
        assert_eq!((back.program.entry, back.stack), (0x8001_0000, (0x801f_fff0, 0)));
    }

    #[test]
    fn a_disc_of_no_program_or_a_bad_name_is_refused() {
        assert!(pack(&PsDisc::new("PROGRAM.EXE", b"not one".to_vec())).unwrap_err().to_string().contains("PROGRAM.EXE"));
        assert!(pack(&PsDisc::new("program.exe", exe())).is_err());
        assert!(pack(&PsDisc::new("DIR/PROGRAM.EXE", exe())).is_err());
        assert!(pack(&PsDisc::new(SYSTEM_CNF, exe())).is_err());
    }
}
