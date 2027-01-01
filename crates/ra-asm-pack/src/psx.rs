//! The `PlayStation`'s executable, the `PS-X EXE`: a 2 KiB header and the text, the program as one
//! flat run of bytes filled up to a multiple of 2 KiB. The header says where the BIOS copies the
//! text, where it enters it, which memory it clears before (the BSS) and where the stack starts.
//!
//! The header is read by `ra-asm-format`'s parser, which [`pack`] also holds its own file to.

use anyhow::{Context, Result, ensure};
use ra_asm_format::psx::{HEADER_SIZE, MAGIC, PsxExe, RAM, RAM_SIZE, Region, fold};

use crate::{Linked, Segment, align_up};

/// The unit the text's size is a multiple of: a sector of the disc.
pub const SECTOR: usize = 0x800;
/// The first address a program may be at: the kernel has the 64 KiB below it.
pub const LOWEST: u64 = RAM + 0x1_0000;

const MARKER: usize = 0x4c;

/// An executable: the program and what the header says beside it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PsExe {
    /// The program. Its entry point is the initial `pc`; its bytes are the text; the BSS after
    /// its last byte is the range the BIOS clears.
    pub program: Linked,
    /// The initial `gp`; zero when the program's start sets it.
    pub gp: u32,
    /// The data range the header records; the BIOS loads nothing there.
    pub data: (u32, u32),
    /// The base of the initial `sp` and `fp` and the offset added to it; a base of zero leaves the
    /// BIOS's own stack.
    pub stack: (u32, u32),
    /// The region marker the BIOS of a console looks at; empty in a homebrew build.
    pub marker: String,
}

/// The `PS-X EXE` file of `exe`. The program must lie in main RAM above the kernel with its BSS,
/// and its entry point in its text.
pub fn pack(exe: &PsExe) -> Result<Vec<u8>> {
    let image = exe.program.image()?;
    let size = align_up(image.bytes.len(), SECTOR);
    let span = image.end().max(image.base + size as u64) - image.base;
    let base = fold(image.base).filter(|(region, _)| *region == Region::Ram).map(|(_, va)| va);
    let fits = base.is_some_and(|base| base >= LOWEST && base + span <= RAM + RAM_SIZE);
    ensure!(
        fits,
        "the program's {span:#x} bytes at {:#010x} do not fit main RAM above the kernel, {:#x} bytes at {LOWEST:#010x}",
        image.base,
        RAM + RAM_SIZE - LOWEST
    );
    let narrow = |value: u64, what: &str| u32::try_from(value).ok().with_context(|| format!("{what} {value:#x} is not a 32-bit address"));
    let text_end = image.base + size as u64;
    let bss_start = image.bss.0.max(text_end);
    let bss = match image.end().saturating_sub(bss_start) {
        0 => (0, 0),
        size => (narrow(bss_start, "the BSS")?, narrow(size, "the BSS size")?),
    };
    ensure!(
        exe.marker.len() <= HEADER_SIZE - MARKER && exe.marker.bytes().all(|b| (0x20..0x7f).contains(&b)),
        "the region marker is {} characters of which not all are printable ASCII, or more than the header's {}",
        exe.marker.len(),
        HEADER_SIZE - MARKER
    );

    let mut out = vec![0; HEADER_SIZE + size];
    out[..MAGIC.len()].copy_from_slice(MAGIC);
    let words = [
        (0x10, narrow(exe.program.entry, "the entry point")?),
        (0x14, exe.gp),
        (0x18, narrow(image.base, "the text")?),
        (0x1c, narrow(size as u64, "the text size")?),
        (0x20, exe.data.0),
        (0x24, exe.data.1),
        (0x28, bss.0),
        (0x2c, bss.1),
        (0x30, exe.stack.0),
        (0x34, exe.stack.1),
    ];
    for (at, word) in words {
        out[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    out[MARKER..MARKER + exe.marker.len()].copy_from_slice(exe.marker.as_bytes());
    out[HEADER_SIZE..HEADER_SIZE + image.bytes.len()].copy_from_slice(&image.bytes);
    PsxExe::parse(&out).context("the executable that was made")?;
    Ok(out)
}

/// Takes the `PS-X EXE` file `file` apart: the inverse of [`pack`]. The text comes back as one
/// segment, its filling with it, and the range the BIOS clears as a segment of BSS alone.
pub fn unpack(file: &[u8]) -> Result<PsExe> {
    let header = PsxExe::parse(file)?;
    let end = HEADER_SIZE + header.text.1 as usize;
    ensure!(file.len() == end, "the file is {:#x} bytes, and its header and text are {end:#x}", file.len());
    let mut program = Linked::flat(header.pc.into(), header.text.0.into(), file[HEADER_SIZE..end].to_vec());
    if header.bss.1 != 0 {
        program.segments.push(Segment::data(header.bss.0.into(), Vec::new(), header.bss.1.into()));
    }
    Ok(PsExe { program, gp: header.gp, data: header.data, stack: header.stack, marker: header.marker })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn the_fixture_comes_apart_and_packs_to_the_same_bytes() {
        let file = fixture("psx/hello.exe");
        let exe = unpack(&file).unwrap();
        assert_eq!((exe.program.entry, exe.program.segments.len()), (0x8001_0094, 1));
        assert_eq!((exe.program.segments[0].address, exe.program.segments[0].bytes.len()), (0x8001_0000, SECTOR));
        assert_eq!((exe.gp, exe.stack, exe.marker.as_str()), (0, (0, 0), ""));
        assert_eq!(pack(&exe).unwrap(), file);
    }

    #[test]
    fn a_program_with_data_bss_and_a_stack_comes_back() {
        let exe = PsExe {
            program: Linked {
                entry: 0x8001_0008,
                segments: vec![Segment::code(0x8001_0000, vec![7; 0x30]), Segment::data(0x8001_0900, vec![1, 2, 3], 0x2000)],
            },
            gp: 0x8001_8000,
            data: (0, 0),
            stack: (0x801f_fff0, 0),
            marker: "a marker".to_owned(),
        };
        let file = pack(&exe).unwrap();
        assert_eq!(file.len(), HEADER_SIZE + 0x1000, "the text is filled up to whole sectors");
        let header = PsxExe::parse(&file).unwrap();
        // The BSS that the text's filling covers is zeros of the file; the rest the BIOS clears.
        assert_eq!((header.text, header.bss), ((0x8001_0000, 0x1000), (0x8001_1000, 0x1903)));
        assert_eq!((header.gp, header.initial_sp(), header.marker.as_str()), (0x8001_8000, Some(0x801f_fff0), "a marker"));
        assert_eq!(&file[HEADER_SIZE + 0x900..HEADER_SIZE + 0x904], &[1, 2, 3, 0]);
        let back = unpack(&file).unwrap();
        assert_eq!((back.gp, back.stack, &back.marker), (exe.gp, exe.stack, &exe.marker));
        assert_eq!(pack(&back).unwrap(), file);
    }

    #[test]
    fn a_program_that_does_not_fit_is_refused_with_the_sizes() {
        let program = Linked { entry: 0x8001_0000, segments: vec![Segment::data(0x8001_0000, vec![0; 0x800], 0x1f_0000)] };
        let err = pack(&PsExe { program, ..PsExe::default() }).unwrap_err().to_string();
        assert!(err.contains("0x1f0800") && err.contains("0x1f0000"), "{err}");
        let program = Linked::flat(0x8000_8000, 0x8000_8000, vec![0; 0x800]);
        let err = pack(&PsExe { program, ..PsExe::default() }).unwrap_err().to_string();
        assert!(err.contains("0x80008000") && err.contains("kernel"), "{err}");
        let program = Linked::flat(0x8002_0000, 0x8001_0000, vec![0; 0x800]);
        assert!(pack(&PsExe { program, ..PsExe::default() }).is_err(), "an entry point outside the text");
    }

    #[test]
    fn a_file_with_more_than_its_text_is_refused() {
        let mut file = fixture("psx/hello.exe");
        file.push(0);
        let err = unpack(&file).unwrap_err().to_string();
        assert!(err.contains("0x1001") && err.contains("0x1000"), "{err}");
        assert!(unpack(b"\x7fELF").is_err());
    }
}
