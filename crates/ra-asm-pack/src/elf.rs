//! The small ELF file a loader reads: a 32-bit executable of a header, its program headers and
//! the bytes of its segments, with no sections. [`write`] makes one of a linked program and
//! [`read`] takes the loadable segments of any 32-bit ELF file back out.
//!
//! The first segment's bytes come straight after the program headers; every later segment starts
//! at the next 16-byte boundary of the file.

use anyhow::{Context, Result, ensure};

use crate::{Linked, Segment, align_up};

/// The machine numbers of the consoles' processors.
pub const MACHINE_MIPS: u16 = 8;
pub const MACHINE_SH: u16 = 42;

const HEADER_SIZE: usize = 0x34;
const PROGRAM_HEADER_SIZE: usize = 0x20;
const SECTION_HEADER_SIZE: usize = 0x28;
const PT_LOAD: u32 = 1;
const SHT_NOBITS: u32 = 8;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
/// The boundary of the file a segment after the first starts at.
const DATA_ALIGN: usize = 16;

/// What an ELF file says beside its segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    pub big_endian: bool,
    pub machine: u16,
    /// The processor's flags, as the header has them.
    pub flags: u32,
    /// The alignment every program header names.
    pub page: u32,
}

/// The fields of a file in its byte order.
struct Fields<'a> {
    bytes: &'a [u8],
    big: bool,
}

impl Fields<'_> {
    fn u16(&self, at: usize) -> Result<u16> {
        let b: [u8; 2] = self.bytes.get(at..at + 2).and_then(|b| b.try_into().ok()).with_context(|| cut(at, self.bytes.len()))?;
        Ok(if self.big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    }

    fn u32(&self, at: usize) -> Result<u32> {
        let b: [u8; 4] = self.bytes.get(at..at + 4).and_then(|b| b.try_into().ok()).with_context(|| cut(at, self.bytes.len()))?;
        Ok(if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }
}

fn cut(at: usize, len: usize) -> String {
    format!("the ELF file's {len:#x} bytes end before the field at offset {at:#x}")
}

/// The header's fields the other functions go by.
struct Header {
    kind: Kind,
    entry: u32,
    /// The offset, the entry size and the count of the program headers, then of the section headers.
    programs: (usize, usize, usize),
    sections: (usize, usize, usize),
}

fn header(elf: &[u8]) -> Result<(Fields<'_>, Header)> {
    ensure!(elf.starts_with(b"\x7fELF"), "the file does not start as an ELF file does");
    ensure!(elf.len() >= HEADER_SIZE, "the ELF file's {:#x} bytes are less than its {HEADER_SIZE:#x}-byte header", elf.len());
    ensure!(elf[4] == 1, "the ELF file is not a 32-bit one (its class at offset 0x4 is {})", elf[4]);
    ensure!(matches!(elf[5], 1 | 2), "the ELF file's byte order at offset 0x5 is {}, neither 1 nor 2", elf[5]);
    let f = Fields { bytes: elf, big: elf[5] == 2 };
    let kind = Kind { big_endian: f.big, machine: f.u16(0x12)?, flags: f.u32(0x24)?, page: 0 };
    let programs = (f.u32(0x1c)? as usize, usize::from(f.u16(0x2a)?), usize::from(f.u16(0x2c)?));
    let sections = (f.u32(0x20)? as usize, usize::from(f.u16(0x2e)?), usize::from(f.u16(0x30)?));
    ensure!(
        programs.2 == 0 || programs.1 >= PROGRAM_HEADER_SIZE,
        "the program headers are {:#x} bytes each, not {PROGRAM_HEADER_SIZE:#x}",
        programs.1
    );
    ensure!(
        sections.2 == 0 || sections.1 >= SECTION_HEADER_SIZE,
        "the section headers are {:#x} bytes each, not {SECTION_HEADER_SIZE:#x}",
        sections.1
    );
    let entry = f.u32(0x18)?;
    Ok((f, Header { kind, entry, programs, sections }))
}

/// The loadable segments of the 32-bit ELF file `elf`, at their load addresses, and what the file
/// says beside them.
pub fn read(elf: &[u8]) -> Result<(Linked, Kind)> {
    let (f, mut header) = header(elf)?;
    let (offset, size, count) = header.programs;
    let mut segments = Vec::new();
    for at in (0..count).map(|n| offset + n * size) {
        if f.u32(at)? != PT_LOAD {
            continue;
        }
        let (from, address, filesz, memsz, flags) =
            (f.u32(at + 4)? as usize, f.u32(at + 12)?, f.u32(at + 16)? as usize, f.u32(at + 20)?, f.u32(at + 24)?);
        let bytes = from.checked_add(filesz).and_then(|end| elf.get(from..end));
        let bytes =
            bytes.with_context(|| format!("the segment's {filesz:#x} bytes at offset {from:#x} run past the file's {:#x}", elf.len()))?;
        ensure!(memsz as usize >= filesz, "the segment at {address:#x} has {filesz:#x} bytes in the file and {memsz:#x} in memory");
        if segments.is_empty() {
            header.kind.page = f.u32(at + 28)?;
        }
        segments.push(Segment {
            address: address.into(),
            bytes: bytes.to_vec(),
            bss: u64::from(memsz) - filesz as u64,
            write: flags & PF_W != 0,
            execute: flags & PF_X != 0,
        });
    }
    Ok((Linked { entry: header.entry.into(), segments }, header.kind))
}

/// How many bytes of `elf` the ELF file is: the end of the last thing its headers name.
pub fn extent(elf: &[u8]) -> Result<usize> {
    let (f, header) = header(elf)?;
    let mut end = HEADER_SIZE;
    let (offset, size, count) = header.programs;
    if count != 0 {
        end = end.max(offset + size * count);
    }
    for at in (0..count).map(|n| offset + n * size) {
        end = end.max(f.u32(at + 4)? as usize + f.u32(at + 16)? as usize);
    }
    let (offset, size, count) = header.sections;
    if count != 0 {
        end = end.max(offset + size * count);
    }
    for at in (0..count).map(|n| offset + n * size) {
        if f.u32(at + 4)? != SHT_NOBITS {
            end = end.max(f.u32(at + 16)? as usize + f.u32(at + 20)? as usize);
        }
    }
    ensure!(end <= elf.len(), "the ELF file's headers name {end:#x} bytes, and there are {:#x}", elf.len());
    Ok(end)
}

/// The ELF file of `linked`: one loadable segment for each of its segments, in their order.
pub fn write(linked: &Linked, kind: &Kind) -> Result<Vec<u8>> {
    let count = u16::try_from(linked.segments.len()).ok().context("the program has more segments than an ELF file can name")?;
    let narrow = |value: u64, what: &str| u32::try_from(value).ok().with_context(|| format!("{what} {value:#x} is not a 32-bit one"));
    let mut out = Vec::new();
    let big = kind.big_endian;
    let u16 = |out: &mut Vec<u8>, value: u16| out.extend_from_slice(&if big { value.to_be_bytes() } else { value.to_le_bytes() });
    let u32 = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&if big { value.to_be_bytes() } else { value.to_le_bytes() });
    out.extend_from_slice(&[0x7f, b'E', b'L', b'F', 1, if big { 2 } else { 1 }, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    u16(&mut out, 2);
    u16(&mut out, kind.machine);
    u32(&mut out, 1);
    u32(&mut out, narrow(linked.entry, "the entry point")?);
    u32(&mut out, HEADER_SIZE as u32);
    u32(&mut out, 0);
    u32(&mut out, kind.flags);
    u16(&mut out, HEADER_SIZE as u16);
    u16(&mut out, PROGRAM_HEADER_SIZE as u16);
    u16(&mut out, count);
    u16(&mut out, SECTION_HEADER_SIZE as u16);
    u16(&mut out, 0);
    u16(&mut out, 0);
    let mut at = HEADER_SIZE + PROGRAM_HEADER_SIZE * linked.segments.len();
    let mut places = Vec::new();
    for (n, segment) in linked.segments.iter().enumerate() {
        if n != 0 {
            at = align_up(at, DATA_ALIGN);
        }
        let address = narrow(segment.address, "the segment address")?;
        let filesz = narrow(segment.bytes.len() as u64, "the segment size")?;
        let memsz = narrow(segment.end() - segment.address, "the segment size")?;
        ensure!(
            u64::from(address) + u64::from(memsz) <= 1 << 32,
            "the segment at {address:#x} ({memsz:#x} bytes) runs past the 32-bit addresses"
        );
        u32(&mut out, PT_LOAD);
        u32(&mut out, narrow(at as u64, "the file offset")?);
        u32(&mut out, address);
        u32(&mut out, address);
        u32(&mut out, filesz);
        u32(&mut out, memsz);
        u32(&mut out, PF_R | if segment.write { PF_W } else { 0 } | if segment.execute { PF_X } else { 0 });
        u32(&mut out, kind.page);
        places.push(at);
        at += segment.bytes.len();
    }
    for (segment, place) in linked.segments.iter().zip(places) {
        out.resize(place, 0);
        out.extend_from_slice(&segment.bytes);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_comes_back_out_of_its_file() {
        let linked = Linked {
            entry: 0x8c01_0004,
            segments: vec![Segment::code(0x8c01_0000, vec![1, 2, 3, 4, 5]), Segment::data(0x8c02_0000, vec![9; 7], 0x30)],
        };
        for big_endian in [false, true] {
            let kind = Kind { big_endian, machine: MACHINE_SH, flags: 0xc, page: 0x80 };
            let file = write(&linked, &kind).unwrap();
            assert_eq!(read(&file).unwrap(), (linked.clone(), kind));
            assert_eq!(extent(&file).unwrap(), file.len());
            assert_eq!(file.len(), 0x80 + 7, "the second segment starts at a 16-byte boundary");
        }
    }

    #[test]
    fn a_file_that_is_cut_or_is_no_elf_is_refused() {
        let file =
            write(&Linked::flat(0x100, 0x100, vec![0; 64]), &Kind { big_endian: true, machine: MACHINE_MIPS, flags: 0, page: 0 }).unwrap();
        assert!(read(&file[..file.len() - 1]).unwrap_err().to_string().contains("run past"));
        assert!(extent(&file[..0x60]).is_err());
        assert!(read(b"PS-X EXE").is_err());
        let mut wide = file;
        wide[4] = 2;
        assert!(read(&wide).unwrap_err().to_string().contains("32-bit"));
    }
}
