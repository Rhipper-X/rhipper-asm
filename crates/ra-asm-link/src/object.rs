//! A 32-bit ELF file as the linker sees it: its sections with their bytes and relocations, and
//! its symbols. Both byte orders are read, and both forms of relocation: the one that keeps what
//! is added in the patched bytes (`REL`) and the one that carries it in the record (`RELA`).
//!
//! The reader does not ask for a relocatable file, so a test can read a linked program with it
//! too; [`Object::relocatable`] says which it is.

use crate::{Error, Result};

/// The section types the linker tells apart.
pub const SHT_PROGBITS: u32 = 1;
pub const SHT_SYMTAB: u32 = 2;
pub const SHT_STRTAB: u32 = 3;
pub const SHT_RELA: u32 = 4;
pub const SHT_NOBITS: u32 = 8;
pub const SHT_REL: u32 = 9;
pub const SHT_INIT_ARRAY: u32 = 14;
pub const SHT_FINI_ARRAY: u32 = 15;
pub const SHT_PREINIT_ARRAY: u32 = 16;
/// The MIPS section that has the object's own value of `gp`.
pub const SHT_MIPS_REGINFO: u32 = 0x7000_0006;

/// The section flags: written to, kept in memory, run.
pub const SHF_WRITE: u32 = 1;
pub const SHF_ALLOC: u32 = 2;
pub const SHF_EXECINSTR: u32 = 4;

/// The kinds of a symbol the linker tells apart.
pub const STT_OBJECT: u8 = 1;
pub const STT_FUNC: u8 = 2;
pub const STT_SECTION: u8 = 3;
pub const STT_FILE: u8 = 4;

/// The processor an object is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    /// `EM_MIPS`, 8.
    Mips,
    /// `EM_SH`, 42.
    Sh,
}

impl Machine {
    /// The number the ELF header has for it.
    pub fn code(self) -> u16 {
        match self {
            Self::Mips => 8,
            Self::Sh => 42,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Mips => "mips",
            Self::Sh => "sh",
        }
    }
}

/// How far a symbol is seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bind {
    Local,
    Global,
    Weak,
}

/// Where a symbol is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Another object has it.
    Undefined,
    /// Its value is an address already.
    Absolute,
    /// Zeroed storage the linker gives a place; the value is its alignment.
    Common,
    /// In the section of this index; the value is the offset into it.
    Section(usize),
}

/// One symbol of an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub value: u32,
    pub size: u32,
    pub bind: Bind,
    /// The `STT_` number.
    pub kind: u8,
    pub place: Place,
}

/// One relocation of a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reloc {
    /// Where in the section the patched bytes are.
    pub at: u32,
    /// The processor's number for what to do.
    pub kind: u8,
    /// The index of the symbol it names.
    pub symbol: usize,
    /// What the record adds, when it is of the form that carries it.
    pub addend: Option<i32>,
}

/// One section of an object. The list keeps every section at its own index, also the ones the
/// linker has no use for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Section {
    pub name: String,
    /// The `SHT_` number.
    pub kind: u32,
    /// The `SHF_` bits.
    pub flags: u32,
    pub address: u32,
    pub size: u32,
    pub align: u32,
    /// Empty for a section that takes no room in the file.
    pub bytes: Vec<u8>,
    pub relocs: Vec<Reloc>,
}

impl Section {
    /// It is kept in memory when the program runs.
    pub fn allocated(&self) -> bool {
        self.flags & SHF_ALLOC != 0
    }

    /// It is zeroed storage, with no bytes in the file.
    pub fn zeroed(&self) -> bool {
        self.kind == SHT_NOBITS
    }
}

/// A read ELF file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    /// The file's name, and for a member of an archive `archive(member)`.
    pub name: String,
    pub machine: Machine,
    /// Its words have their high byte first.
    pub big: bool,
    /// The processor's flags of the header.
    pub flags: u32,
    /// It is a relocatable file, not a linked one.
    pub relocatable: bool,
    /// The header's entry, which is zero in a relocatable file.
    pub entry: u32,
    /// The value of `gp` the object's own `gp`-relative addends count from.
    pub gp: u32,
    pub sections: Vec<Section>,
    pub symbols: Vec<Symbol>,
}

/// Reads and writes of one byte order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Order(pub bool);

impl Order {
    pub(crate) fn u16(self, bytes: &[u8], at: usize) -> Option<u16> {
        let b = *bytes.get(at..)?.first_chunk::<2>()?;
        Some(if self.0 { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    }

    pub(crate) fn u32(self, bytes: &[u8], at: usize) -> Option<u32> {
        let b = *bytes.get(at..)?.first_chunk::<4>()?;
        Some(if self.0 { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }

    pub(crate) fn put16(self, out: &mut Vec<u8>, value: u16) {
        out.extend_from_slice(&if self.0 { value.to_be_bytes() } else { value.to_le_bytes() });
    }

    pub(crate) fn put32(self, out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&if self.0 { value.to_be_bytes() } else { value.to_le_bytes() });
    }

    pub(crate) fn set32(self, bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&if self.0 { value.to_be_bytes() } else { value.to_le_bytes() });
    }
}

/// The text at `at` of a string table, up to its zero.
fn text(table: &[u8], at: u32) -> Option<String> {
    let bytes = table.get(at as usize..)?;
    Some(String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or_default()).into_owned())
}

impl Object {
    /// Reads an ELF file; `name` is what errors and the map call it.
    ///
    /// # Errors
    /// When the file is not 32-bit ELF for MIPS or `SuperH`, or one of its tables points past its
    /// end.
    pub fn parse(name: &str, file: &[u8]) -> Result<Self> {
        let bad = |what: &str| Error::Object { name: name.to_owned(), what: what.to_owned() };
        if !file.starts_with(b"\x7fELF") || file.len() < 52 {
            return Err(bad("it is not an ELF file"));
        }
        if file[4] != 1 {
            return Err(bad("it is not a 32-bit ELF file"));
        }
        let order = Order(match file[5] {
            1 => false,
            2 => true,
            _ => return Err(bad("its byte order is not known")),
        });
        let half = |at: usize| order.u16(file, at).ok_or_else(|| bad("a table runs past the end of the file"));
        let word = |at: usize| order.u32(file, at).ok_or_else(|| bad("a table runs past the end of the file"));
        let machine = match half(18)? {
            8 => Machine::Mips,
            42 => Machine::Sh,
            _ => return Err(bad("it is for a processor this linker does not know")),
        };
        let relocatable = half(16)? == 1;
        let (entry, start, flags) = (word(24)?, word(32)? as usize, word(36)?);
        let (each, count, names) = (half(46)? as usize, half(48)? as usize, half(50)? as usize);
        if count != 0 && each < 40 {
            return Err(bad("its section headers are too short"));
        }

        // Each header as its ten words, then the bytes each one names.
        let mut headers = Vec::with_capacity(count);
        for n in 0..count {
            let mut header = [0u32; 10];
            for (k, field) in header.iter_mut().enumerate() {
                *field = word(start + each * n + 4 * k)?;
            }
            headers.push(header);
        }
        let bytes_of = |header: &[u32; 10]| -> Result<&[u8]> {
            if header[1] == SHT_NOBITS {
                return Ok(&[]);
            }
            let (from, size) = (header[4] as usize, header[5] as usize);
            file.get(from..from.checked_add(size).ok_or_else(|| bad("a section is too large"))?)
                .ok_or_else(|| bad("a section runs past the end of the file"))
        };
        let titles = match headers.get(names) {
            Some(header) => bytes_of(header)?,
            None => &[],
        };

        let mut sections = Vec::with_capacity(count);
        let mut gp = 0;
        for header in &headers {
            let bytes = bytes_of(header)?;
            if header[1] == SHT_MIPS_REGINFO {
                gp = order.u32(bytes, 20).unwrap_or(0);
            }
            // Tables the linker reads through their headers need no copy of their bytes.
            let keep = !matches!(header[1], SHT_SYMTAB | SHT_STRTAB | SHT_REL | SHT_RELA);
            sections.push(Section {
                name: text(titles, header[0]).unwrap_or_default(),
                kind: header[1],
                flags: header[2],
                address: header[3],
                size: header[5],
                align: header[8].max(1),
                bytes: if keep { bytes.to_vec() } else { Vec::new() },
                relocs: Vec::new(),
            });
        }

        let mut symbols = Vec::new();
        if let Some(table) = headers.iter().find(|h| h[1] == SHT_SYMTAB) {
            let strings = headers.get(table[6] as usize).map(&bytes_of).transpose()?.unwrap_or(&[]);
            let records = bytes_of(table)?;
            for record in records.as_chunks::<16>().0 {
                let field = |at| order.u32(record, at).unwrap_or(0);
                let place = match order.u16(record, 14).unwrap_or(0) {
                    0 => Place::Undefined,
                    0xfff1 => Place::Absolute,
                    0xfff2 => Place::Common,
                    n if (n as usize) < count => Place::Section(n as usize),
                    _ => return Err(bad("a symbol is in a section that is not there")),
                };
                symbols.push(Symbol {
                    name: text(strings, field(0)).ok_or_else(|| bad("a symbol's name is past the end of the names"))?,
                    value: field(4),
                    size: field(8),
                    bind: match record[12] >> 4 {
                        0 => Bind::Local,
                        2 => Bind::Weak,
                        _ => Bind::Global,
                    },
                    kind: record[12] & 15,
                    place,
                });
            }
        }

        for header in headers.iter().filter(|h| matches!(h[1], SHT_REL | SHT_RELA)) {
            let with_addend = header[1] == SHT_RELA;
            let of = header[7] as usize;
            if of >= count {
                return Err(bad("relocations of a section that is not there"));
            }
            let records = bytes_of(header)?;
            for record in records.chunks_exact(if with_addend { 12 } else { 8 }) {
                let info = order.u32(record, 4).unwrap_or(0);
                let symbol = (info >> 8) as usize;
                if symbol >= symbols.len() {
                    return Err(bad("a relocation names a symbol that is not there"));
                }
                sections[of].relocs.push(Reloc {
                    at: order.u32(record, 0).unwrap_or(0),
                    kind: info as u8,
                    symbol,
                    addend: with_addend.then(|| order.u32(record, 8).unwrap_or(0) as i32),
                });
            }
        }

        Ok(Self { name: name.to_owned(), machine, big: order.0, flags, relocatable, entry, gp, sections, symbols })
    }

    /// The section of this name, when the file has one.
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    /// The symbol of this name that is not a local one, when the file has one.
    pub fn symbol(&self, name: &str) -> Option<&Symbol> {
        self.symbols.iter().find(|s| s.name == name && s.bind != Bind::Local)
    }
}
