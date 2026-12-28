//! The boot ROM of a `PlayStation 2` as the files it is made of. The ROM is an archive: its first
//! file, `RESET`, is the code at the reset vector, and the second, `ROMDIR`, names every file
//! with its size, in the order they lie in, each at the next multiple of sixteen bytes.
//!
//! A file can be put back changed ([`Ps2Rom::replace`]): it stays where it was, since the code of
//! the ROM and its other files name places in it, so it may only grow into the blank after it.

use anyhow::{Context, Result, bail, ensure};

const ENTRY: usize = 16;
const NAME: usize = 10;
/// The name of the blanks between files.
const BLANK: &str = "-";

/// What a file of the ROM is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A program of the main processor, linked for one address.
    Main,
    /// A module of the I/O processor, which its loader relocates.
    Module,
    /// Data, or code with no header.
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    /// Where it lies in the ROM, and its size there.
    pub offset: usize,
    pub size: usize,
    pub kind: Kind,
}

pub struct Ps2Rom {
    bytes: Vec<u8>,
    pub files: Vec<File>,
    /// Where the directory is.
    directory: usize,
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn kind(bytes: &[u8]) -> Kind {
    if !bytes.starts_with(b"\x7fELF") {
        return Kind::Plain;
    }
    match bytes.get(16..18) {
        Some([0x80, 0xff]) => Kind::Module,
        Some([2, 0]) => Kind::Main,
        _ => Kind::Plain,
    }
}

impl Ps2Rom {
    /// Whether `bytes` start as such a ROM does: the directory's first entry is the size of what
    /// is in front of it.
    pub fn is(bytes: &[u8]) -> bool {
        directory(bytes).is_some()
    }

    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        let directory = directory(&bytes).context("no PlayStation 2 boot ROM: it has no directory of files")?;
        let (mut files, mut offset) = (Vec::new(), 0usize);
        for entry in bytes[directory..].chunks_exact(ENTRY) {
            let name = entry[..NAME].split(|&b| b == 0).next().unwrap_or_default();
            if name.is_empty() {
                break;
            }
            let name = String::from_utf8_lossy(name).into_owned();
            let size = word(entry, 12).unwrap_or(0) as usize;
            let end = offset.checked_add(size).filter(|&end| end <= bytes.len());
            let end = end.with_context(|| format!("the ROM's file {name} goes past its end"))?;
            files.push(File { kind: kind(&bytes[offset..end]), name, offset, size });
            offset = end.next_multiple_of(ENTRY);
        }
        Ok(Self { bytes, files, directory })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The bytes of a file.
    pub fn read(&self, file: &File) -> &[u8] {
        &self.bytes[file.offset..file.offset + file.size]
    }

    /// The most bytes the file at `n` may have: to the next file that is no blank.
    pub fn room(&self, n: usize) -> usize {
        let next = self.files[n + 1..].iter().find(|f| f.name != BLANK).map_or(self.bytes.len(), |f| f.offset);
        next - self.files[n].offset
    }

    /// Puts `with` in the place of the file at `n`. What it leaves of the file's room is blank, and
    /// every other file stays where it is.
    pub fn replace(&mut self, n: usize, with: &[u8]) -> Result<()> {
        ensure!(n < self.files.len(), "the ROM has no file {n}");
        let (File { name, offset, size, .. }, room) = (self.files[n].clone(), self.room(n));
        if with.len() > room {
            bail!("{name} has {} bytes, and the ROM has room for {room} there", with.len());
        }
        let blank = self.files.get(n + 1).filter(|f| f.name == BLANK).cloned();
        let old = size.next_multiple_of(ENTRY);
        let new = with.len().next_multiple_of(ENTRY);
        if new != old {
            // The files after it are found by the sizes before them: the blank takes the difference.
            let Some(blank) = blank.filter(|b| b.size.is_multiple_of(ENTRY) && b.size + old >= new) else {
                // With no blank to take it, the file keeps its size, zeros at its end.
                ensure!(new < old, "{name} does not fit: nothing blank is after it");
                self.bytes[offset..offset + size].fill(0);
                self.bytes[offset..offset + with.len()].copy_from_slice(with);
                return Ok(());
            };
            self.resize(n + 1, blank.size + old - new);
            self.files[n + 1].offset = offset + new;
        }
        self.bytes[offset..offset + old.max(new)].fill(0);
        self.bytes[offset..offset + with.len()].copy_from_slice(with);
        self.resize(n, with.len());
        Ok(())
    }

    fn resize(&mut self, n: usize, size: usize) {
        let at = self.directory + n * ENTRY + 12;
        self.bytes[at..at + 4].copy_from_slice(&(size as u32).to_le_bytes());
        self.files[n].size = size;
    }
}

/// Where the ROM's directory is: at the end of its first file, whose size it gives.
fn directory(bytes: &[u8]) -> Option<usize> {
    const FIRST: &[u8; NAME] = b"RESET\0\0\0\0\0";
    const FARTHEST: usize = 0x8_0000;
    let within = bytes.len().min(FARTHEST);
    (0..within.saturating_sub(2 * ENTRY)).step_by(ENTRY).find(|&at| {
        bytes[at..].starts_with(FIRST)
            && bytes[at + ENTRY..].starts_with(b"ROMDIR\0")
            && word(bytes, at + 12).is_some_and(|size| (size as usize).next_multiple_of(ENTRY) == at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ROM of a start, its directory and `files`.
    fn rom(files: &[(&str, &[u8])]) -> Vec<u8> {
        let start = [1u8; 40];
        let size = (files.len() + 3) * ENTRY;
        let mut directory = Vec::new();
        let sizes = [("RESET", start.len()), ("ROMDIR", size)].into_iter().chain(files.iter().map(|(name, bytes)| (*name, bytes.len())));
        for (name, size) in sizes {
            let mut entry = [0; ENTRY];
            entry[..name.len()].copy_from_slice(name.as_bytes());
            entry[12..].copy_from_slice(&(size as u32).to_le_bytes());
            directory.extend(entry);
        }
        directory.resize(size, 0);
        let mut out = Vec::new();
        for bytes in [&start[..], &directory].into_iter().chain(files.iter().map(|(_, bytes)| *bytes)) {
            out.extend(bytes);
            out.resize(out.len().next_multiple_of(ENTRY), 0);
        }
        out
    }

    fn sample() -> Ps2Rom {
        let files: [(&str, &[u8]); 4] =
            [("ONE", &[2; 20]), ("-", &[0; 32]), ("TWO", &[3; 16]), ("THREE", b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0\x80\xff")];
        Ps2Rom::parse(rom(&files)).expect("the ROM reads")
    }

    #[test]
    fn the_files_of_a_rom_are_where_the_sizes_before_them_say() {
        let rom = sample();
        let names: Vec<(&str, usize, Kind)> = rom.files.iter().map(|f| (f.name.as_str(), rom.read(f).len(), f.kind)).collect();
        let plain = Kind::Plain;
        let expected = [("RESET", 40, plain), ("ROMDIR", 112, plain), ("ONE", 20, plain), ("-", 32, plain), ("TWO", 16, plain)];
        assert_eq!(names[..5], expected);
        assert_eq!(names[5], ("THREE", 18, Kind::Module));
        assert_eq!(rom.read(&rom.files[4]), [3; 16]);
        assert!(!Ps2Rom::is(&[0; 4096]));
    }

    #[test]
    fn a_file_put_back_as_it_was_changes_nothing() {
        let mut rom = sample();
        let before = rom.bytes().to_vec();
        for n in 0..rom.files.len() {
            let same = rom.read(&rom.files[n]).to_vec();
            rom.replace(n, &same).expect("it fits");
        }
        assert_eq!(rom.bytes(), before);
    }

    #[test]
    fn a_file_grows_into_the_blank_after_it_and_no_further() {
        let mut rom = sample();
        let (two, three) = (rom.files[4].clone(), rom.files[5].clone());
        rom.replace(2, &[9; 50]).expect("it fits");
        let again = Ps2Rom::parse(rom.bytes().to_vec()).expect("the ROM reads");
        assert_eq!(again.read(&again.files[2]), [9; 50]);
        assert_eq!((&again.files[4], &again.files[5]), (&two, &three));
        assert!(rom.replace(2, &[9; 65]).is_err());
        assert!(rom.replace(4, &[9; 17]).is_err());
        rom.replace(4, &[7; 3]).expect("a smaller one fits");
        assert_eq!(rom.read(&rom.files[4]), [7; 3]);
        assert_eq!(rom.bytes()[two.offset..three.offset], [[7; 3].as_slice(), &[0; 13]].concat());
    }
}
