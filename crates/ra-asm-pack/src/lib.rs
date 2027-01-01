//! The packagers: from a linked program to the file a console or its emulator loads, and back.
//!
//! A linked program is a [`Linked`]: an entry point and a list of [`Segment`]s, each an address
//! and the bytes that go there. Every console has a module here that packs one into its file and
//! unpacks the file again, so the round trip is the test of both:
//!
//! - [`n64`]: the Nintendo 64's `.z64` ROM. The boot code is the caller's, given as bytes.
//! - [`dreamcast`]: the Dreamcast's `1ST_READ.BIN`, plain or scrambled. The disc's boot sector is
//!   the caller's; only its text fields are read and written.
//! - [`psx`]: the `PlayStation`'s `PS-X EXE`.
//! - [`psx_disc`]: the `PlayStation`'s disc around that executable: whole mode 2 sectors with
//!   `SYSTEM.CNF`. The licence sectors are zeros.
//! - [`ps2`]: the `PlayStation 2`'s ELF file and its disc with `SYSTEM.CNF`.
//! - [`pbp`]: the PSP's `EBOOT.PBP`, the plain container of named parts.
//! - [`saturn`]: the Saturn's disc: the system ID and the first-read file. The security code and
//!   the boot code of the system area are the caller's, given as bytes.
//! - [`gamecube`]: the `GameCube`'s `DOL` and its disc image, the `GCM`. The apploader is the
//!   caller's, given as bytes.
//! - [`gba`]: the Game Boy Advance's cartridge ROM and its header. The logo is the caller's,
//!   given as bytes.
//!
//! [`elf`] writes and reads the small ELF file some of them carry, and [`iso`] writes the ISO
//! 9660 file system of the discs. Nothing here encrypts, signs or checks a signature: a file that
//! needs one is not made here.
//!
//! A packager refuses a program that does not fit the console's memory, and says both sizes.
//!
//! # What is checked against what
//!
//! The repository's own readers read back what these modules write, in their tests: the ISO 9660
//! reader, the disc reader and the sector sealing of `ra-asm-platform` (every file and sector of
//! the discs, `SYSTEM.CNF`'s boot line), `ra-asm-format`'s ELF and `PS-X EXE` parsers,
//! `ra-asm-ppc`'s `DOL` reader and `ra-asm-pe`'s recognition of a Game Boy Advance ROM by its
//! header's branch, fixed byte and checksum.
//!
//! The rest is written from the public descriptions of the formats and is checked only against
//! this crate's own readers, not against a console or its firmware:
//!
//! - [`saturn`]: the whole system ID (the places of its fields), the memory a first-read file
//!   may load to, and that the boot code takes the first file of the root.
//! - [`gamecube`]: the `GCM`'s disc header and `bi2.bin` fields, the file table's layout, the
//!   meaning of the header's two "user" numbers and the boundaries parts start at.
//! - [`psx_disc`] and [`ps2`]: the lines of `SYSTEM.CNF` after the boot line (`TCB`, `EVENT`,
//!   `STACK`; `VER`, `VMODE`) and the `PLAYSTATION` system identifier.
//! - [`iso`]: the CD-ROM XA fields of a volume (the mark in the descriptor and the fourteen
//!   bytes a directory record ends in), and the path tables, which no reader here uses.
//! - [`gba`]: the unit code, the device type and the reserved bytes of the header, all zeros.

use anyhow::{Result, bail, ensure};

pub mod dreamcast;
pub mod elf;
pub mod gamecube;
pub mod gba;
pub mod iso;
pub mod n64;
pub mod pbp;
pub mod ps2;
pub mod psx;
pub mod psx_disc;
pub mod saturn;

/// The largest flat image made of a program: more than any of the consoles has memory.
const MAX_IMAGE: u64 = 0x1000_0000;

/// A part of a linked program: bytes at an address, and memory after them the program expects to
/// be zero when it starts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Segment {
    pub address: u64,
    pub bytes: Vec<u8>,
    /// How many bytes of zeroed memory follow `bytes`: the BSS.
    pub bss: u64,
    pub write: bool,
    pub execute: bool,
}

impl Segment {
    /// A segment of code: read and run, not written.
    pub fn code(address: u64, bytes: Vec<u8>) -> Self {
        Self { address, bytes, bss: 0, write: false, execute: true }
    }

    /// A segment of data, with `bss` bytes of zeroed memory after it.
    pub fn data(address: u64, bytes: Vec<u8>, bss: u64) -> Self {
        Self { address, bytes, bss, write: true, execute: false }
    }

    /// The address after the segment's bytes.
    pub fn file_end(&self) -> u64 {
        self.address + self.bytes.len() as u64
    }

    /// The address after the segment's bytes and its BSS.
    pub fn end(&self) -> u64 {
        self.file_end() + self.bss
    }
}

/// A linked program: what a linker hands a packager.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Linked {
    pub entry: u64,
    pub segments: Vec<Segment>,
}

/// A linked program as one run of bytes, the gaps between its segments filled with zeros.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The address of the first byte.
    pub base: u64,
    pub bytes: Vec<u8>,
    /// Where the zeroed memory after the bytes starts, and how much of it there is.
    pub bss: (u64, u64),
}

impl Image {
    /// The address after the image's bytes.
    pub fn file_end(&self) -> u64 {
        self.base + self.bytes.len() as u64
    }

    /// The address after everything the program uses: its bytes and its BSS.
    pub fn end(&self) -> u64 {
        self.file_end().max(self.bss.0 + self.bss.1)
    }
}

impl Linked {
    /// A program of one segment of code, entered at `entry`.
    pub fn flat(entry: u64, address: u64, bytes: Vec<u8>) -> Self {
        Self { entry, segments: vec![Segment::code(address, bytes)] }
    }

    /// The program as one run of bytes from its lowest address. Segments that overlap are refused.
    /// BSS that lies between two segments is zeros of the image; BSS after the last byte is the
    /// image's `bss`.
    pub fn image(&self) -> Result<Image> {
        let mut segments: Vec<&Segment> = self.segments.iter().filter(|s| !s.bytes.is_empty() || s.bss != 0).collect();
        segments.sort_by_key(|s| s.address);
        for pair in segments.windows(2) {
            ensure!(
                pair[0].end() <= pair[1].address,
                "the segment at {:#x} ({:#x} bytes) runs into the segment at {:#x}",
                pair[0].address,
                pair[0].end() - pair[0].address,
                pair[1].address
            );
        }
        let filled = || segments.iter().filter(|s| !s.bytes.is_empty());
        let Some(base) = filled().map(|s| s.address).min() else { bail!("the program has no bytes") };
        let file_end = filled().map(|s| s.file_end()).max().unwrap_or(base);
        ensure!(
            file_end - base <= MAX_IMAGE,
            "the program spans {:#x} bytes from {base:#x}, more than the {MAX_IMAGE:#x} of an image",
            file_end - base
        );
        let mut bytes = vec![0; (file_end - base) as usize];
        for segment in filled() {
            let at = (segment.address - base) as usize;
            bytes[at..at + segment.bytes.len()].copy_from_slice(&segment.bytes);
        }
        let end = segments.iter().map(|s| s.end()).max().unwrap_or(file_end);
        let start = segments.iter().filter(|s| s.bss != 0 && s.file_end() >= file_end).map(|s| s.file_end()).min().unwrap_or(file_end);
        Ok(Image { base, bytes, bss: (start, end.saturating_sub(start)) })
    }
}

/// `value` rounded up to a multiple of `to`.
pub(crate) fn align_up(value: usize, to: usize) -> usize {
    if to <= 1 { value } else { value.div_ceil(to) * to }
}

/// A fixture of the repository's `testdata`.
#[cfg(test)]
pub(crate) fn fixture(path: &str) -> Vec<u8> {
    let full = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(path);
    std::fs::read(&full).unwrap_or_else(|err| panic!("cannot read {}: {err}", full.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_fills_the_gaps_and_keeps_the_last_bss() {
        let linked = Linked {
            entry: 0x1000,
            segments: vec![Segment::data(0x1010, vec![3, 4], 6), Segment { bss: 4, ..Segment::code(0x1000, vec![1, 2]) }],
        };
        let image = linked.image().unwrap();
        assert_eq!((image.base, image.bss), (0x1000, (0x1012, 6)));
        assert_eq!(image.bytes, [1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 4]);
        assert_eq!(image.end(), 0x1018);
    }

    #[test]
    fn segments_that_overlap_are_refused() {
        let linked = Linked { entry: 0, segments: vec![Segment::code(0x100, vec![0; 0x20]), Segment::code(0x110, vec![0; 4])] };
        let err = linked.image().unwrap_err().to_string();
        assert!(err.contains("0x100") && err.contains("0x110"), "{err}");
        assert!(Linked::default().image().is_err(), "a program without bytes");
    }
}
