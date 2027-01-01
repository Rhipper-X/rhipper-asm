//! The update package of a `PlayStation 3`, the file a console takes its firmware from
//! (`PS3UPDAT.PUP`). The package is a table of numbered entries, big-endian: the version as text,
//! the licence, the program that installs the rest, and two archives, one of the menu's tables and
//! one of the firmware's own files. The archives are plain `tar` files, read here to their members.
//!
//! What the members are is told, not undone: a program, a package of the system or a list of
//! revoked files starts with the header of a sealed file, whose body is encrypted. [`Seal`] says
//! which kind it is; nothing here opens one.

use anyhow::{Result, bail, ensure};

use crate::{ByteOrder, Reader};

mod aes;
pub mod module;
pub mod sealed;

/// The identifier at the start of the package.
pub const MAGIC: &[u8; 8] = b"SCEUF\0\0\0";
/// The identifier at the start of a sealed file.
const SEALED: &[u8; 4] = b"SCE\0";
/// The size of an archive's blocks: a member's header is one, and its bytes fill whole ones.
const BLOCK: usize = 512;
/// The names of the entries a package has, by their numbers.
const NAMES: [(u64, &str); 12] = [
    (0x100, "version.txt"),
    (0x101, "license.xml"),
    (0x102, "promo_flags.txt"),
    (0x103, "update_flags.txt"),
    (0x104, "patch_build.txt"),
    (0x200, "ps3swu.self"),
    (0x201, "vsh.tar"),
    (0x202, "dots.txt"),
    (0x203, "patch_data.pkg"),
    (0x300, "update_files.tar"),
    (0x501, "spkg_hdr.tar"),
    (0x601, "ps3swu2.self"),
];

/// What a sealed file holds, as its header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seal {
    /// A program or a module.
    Program,
    /// A list of revoked files.
    Revoked,
    /// A package of the system's files.
    Package,
    /// A security policy profile.
    Profile,
    /// A kind this reader has no name for.
    Other(u16),
}

impl Seal {
    /// The kind in a word, for a listing.
    pub fn name(self) -> &'static str {
        match self {
            Self::Program => "program",
            Self::Revoked => "revoked list",
            Self::Package => "system package",
            Self::Profile => "policy profile",
            Self::Other(_) => "of an unknown kind",
        }
    }
}

/// The kind of sealed file `bytes` start, or `None` of a plain file.
pub fn seal(bytes: &[u8]) -> Option<Seal> {
    let kind = u16::from_be_bytes(bytes.get(10..12)?.try_into().ok()?);
    (bytes.starts_with(SEALED)).then_some(match kind {
        1 => Seal::Program,
        2 => Seal::Revoked,
        3 => Seal::Package,
        4 => Seal::Profile,
        other => Seal::Other(other),
    })
}

/// One entry of a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Its number in the package's table.
    pub id: u64,
    /// The name its number has, if it is one of those a package is known to have.
    pub name: Option<&'static str>,
    pub bytes: &'a [u8],
}

impl Entry<'_> {
    /// The name to show: its own, or its number.
    pub fn shown(&self) -> String {
        self.name.map_or_else(|| format!("entry {:#x}", self.id), str::to_owned)
    }
}

/// An update package, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package<'a> {
    /// The version of the package's own layout.
    pub layout: u64,
    /// The build the package installs, a number that only grows.
    pub build: u64,
    pub entries: Vec<Entry<'a>>,
}

impl<'a> Package<'a> {
    /// Reads the table of a package. An entry that lies outside the file is refused.
    pub fn read(bytes: &'a [u8]) -> Result<Self> {
        ensure!(bytes.starts_with(MAGIC), "not an update package: it does not start with SCEUF");
        let r = Reader::new(bytes).with_order(ByteOrder::Big);
        let (layout, build) = (r.u64(8, "the layout's version")?, r.u64(16, "the build")?);
        let count = r.u64(24, "the number of entries")?;
        ensure!(count <= 0x1000, "an update package of {count} entries");
        let mut entries = Vec::new();
        for n in 0..count as usize {
            let at = 0x30 + n * 0x20;
            let id = r.u64(at, "an entry's number")?;
            let (offset, len) = (r.u64(at + 8, "an entry's offset")?, r.u64(at + 16, "an entry's size")?);
            let (Ok(offset), Ok(len)) = (usize::try_from(offset), usize::try_from(len)) else {
                bail!("entry {id:#x} lies outside the file");
            };
            let name = NAMES.iter().find(|(known, _)| *known == id).map(|(_, name)| *name);
            entries.push(Entry { id, name, bytes: r.slice(offset, len, "an entry")? });
        }
        Ok(Self { layout, build, entries })
    }

    /// The version the package says it is, the text of its first entry: `1.02`.
    pub fn version(&self) -> Option<&'a str> {
        let entry = self.entries.iter().find(|entry| entry.id == 0x100)?;
        std::str::from_utf8(entry.bytes).ok().map(str::trim)
    }
}

/// The files of a `tar` archive, each with its name, or `None` of bytes that are no archive:
/// those whose first block has not the sum a member's header ends with.
pub fn archive(bytes: &[u8]) -> Option<Vec<(String, &[u8])>> {
    let text = |field: &[u8]| {
        let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
        std::str::from_utf8(&field[..end]).ok().map(|text| text.trim().to_owned())
    };
    let number = |field: &[u8]| text(field).and_then(|digits| u64::from_str_radix(&digits, 8).ok());
    let mut files = Vec::new();
    let mut at = 0;
    while let Some(header) = bytes.get(at..at + BLOCK) {
        if header.iter().all(|&b| b == 0) {
            break;
        }
        // The sum is of the header with its own field as spaces.
        let sum: u64 = header.iter().enumerate().map(|(n, &b)| if (148..156).contains(&n) { 32 } else { u64::from(b) }).sum();
        if number(&header[148..156]) != Some(sum) {
            return None;
        }
        let len = usize::try_from(number(&header[124..136])?).ok()?;
        let mut name = text(&header[..100])?;
        if &header[257..262] == b"ustar"
            && let Some(before) = text(&header[345..500]).filter(|before| !before.is_empty())
        {
            name = format!("{before}/{name}");
        }
        if matches!(header[156], 0 | b'0') && !name.ends_with('/') {
            files.push((name, bytes.get(at + BLOCK..at + BLOCK + len)?));
        }
        at += BLOCK + len.div_ceil(BLOCK) * BLOCK;
    }
    (at > 0).then_some(files)
}

/// The files of the core system's container, what its system package holds: the loaders, the
/// hypervisor and the kernel, each with its name. `None` of bytes that are no such container:
/// those that do not start with its version, its number of files and its own size.
pub fn core_system(bytes: &[u8]) -> Option<Vec<(String, &[u8])>> {
    const ROW: usize = 0x30;
    let r = Reader::new(bytes).with_order(ByteOrder::Big);
    let (version, count, size) = (r.u32(0, "").ok()?, r.u32(4, "").ok()? as usize, r.u64(8, "").ok()?);
    if version != 1 || count == 0 || count > 0x400 || size != bytes.len() as u64 {
        return None;
    }
    (0..count)
        .map(|n| {
            let at = 0x10 + n * ROW;
            let (offset, len) = (r.u64(at, "").ok()?, r.u64(at + 8, "").ok()?);
            let name = r.cstr(at + 0x10, 0x20, "").ok()?.to_owned();
            Some((name, bytes.get(usize::try_from(offset).ok()?..)?.get(..usize::try_from(len).ok()?)?))
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An archive of files, as `tar` writes one.
    pub(crate) fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut all = Vec::new();
        for (name, bytes) in files {
            let mut header = [0u8; BLOCK];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[124..135].copy_from_slice(format!("{:011o}", bytes.len()).as_bytes());
            header[156] = b'0';
            header[148..156].fill(b' ');
            let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
            header[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
            all.extend(header);
            all.extend(*bytes);
            all.resize(all.len().div_ceil(BLOCK) * BLOCK, 0);
        }
        all.extend([0; BLOCK * 2]);
        all
    }

    /// A package of entries.
    pub(crate) fn package(entries: &[(u64, &[u8])]) -> Vec<u8> {
        let mut all = MAGIC.to_vec();
        let mut at = 0x30 + entries.len() * 0x20;
        for word in [1, 1788, entries.len(), at, entries.iter().map(|(_, bytes)| bytes.len()).sum()] {
            all.extend((word as u64).to_be_bytes());
        }
        for (id, bytes) in entries {
            for word in [*id, at as u64, bytes.len() as u64, 0] {
                all.extend(word.to_be_bytes());
            }
            at += bytes.len();
        }
        entries.iter().for_each(|(_, bytes)| all.extend(*bytes));
        all
    }

    /// The start of a sealed file of a kind.
    pub(crate) fn sealed(kind: u16) -> Vec<u8> {
        let mut all = SEALED.to_vec();
        all.extend([0, 0, 0, 2, 0, 0]);
        all.extend(kind.to_be_bytes());
        all.extend([0x5a; 52]);
        all
    }

    #[test]
    fn a_package_gives_its_version_and_its_entries_by_name() {
        let inner = tar(&[("CORE.pkg", &sealed(3)), ("etc/table.txt", b"1\n2\n")]);
        let bytes = package(&[(0x100, b"1.02\n"), (0x200, &sealed(1)), (0x300, &inner), (0x7777, b"?")]);
        let package = Package::read(&bytes).unwrap();
        assert_eq!((package.layout, package.build, package.version()), (1, 1788, Some("1.02")));
        let names: Vec<String> = package.entries.iter().map(Entry::shown).collect();
        assert_eq!(names, ["version.txt", "ps3swu.self", "update_files.tar", "entry 0x7777"]);
        assert_eq!(seal(package.entries[1].bytes), Some(Seal::Program));
        assert_eq!(seal(package.entries[0].bytes), None);
        let files = archive(package.entries[2].bytes).unwrap();
        assert_eq!(files.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["CORE.pkg", "etc/table.txt"]);
        assert_eq!((seal(files[0].1), files[1].1), (Some(Seal::Package), &b"1\n2\n"[..]));
    }

    #[test]
    fn the_core_system_gives_its_files_by_name() {
        let files: [(&str, &[u8]); 2] = [("first", b"one"), ("second.self", b"another")];
        let mut all = Vec::new();
        for word in [1u32, 2] {
            all.extend(word.to_be_bytes());
        }
        all.extend(((0x10 + 2 * 0x30 + 10) as u64).to_be_bytes());
        let mut at = 0x10 + 2 * 0x30;
        for (name, bytes) in files {
            all.extend((at as u64).to_be_bytes());
            all.extend((bytes.len() as u64).to_be_bytes());
            let mut field = [0u8; 0x20];
            field[..name.len()].copy_from_slice(name.as_bytes());
            all.extend(field);
            at += bytes.len();
        }
        files.iter().for_each(|(_, bytes)| all.extend(*bytes));
        let read = core_system(&all).unwrap();
        assert_eq!(read, [("first".to_owned(), &b"one"[..]), ("second.self".to_owned(), &b"another"[..])]);
        assert_eq!(core_system(&all[..all.len() - 1]), None, "its size is not the file's");
        assert_eq!(core_system(b"1.02\n"), None);
    }

    #[test]
    fn what_is_no_package_or_no_archive_is_refused() {
        assert!(Package::read(b"SCEUF\0\0").is_err());
        assert!(Package::read(&[0; 64]).is_err());
        let mut cut = package(&[(0x100, b"1.02\n")]);
        cut.truncate(cut.len() - 2);
        assert!(Package::read(&cut).is_err(), "an entry past the end of the file");
        assert_eq!(archive(b"1.02\n"), None);
        assert_eq!(archive(&sealed(3)), None);
        assert_eq!(archive(&[0x41; 1024]), None);
    }
}
