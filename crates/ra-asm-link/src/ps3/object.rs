//! A relocatable 64-bit object of the 64-bit PowerPC, read: its sections with their bytes and
//! relocations, and its symbols.

use crate::{Error, Result};

pub(super) const SHT_NOBITS: u32 = 8;
const SHT_INIT_ARRAY: u32 = 14;
const SHT_FINI_ARRAY: u32 = 15;
const SHF_WRITE: u64 = 1;
pub(super) const SHF_ALLOC: u64 = 2;
const SHF_EXECINSTR: u64 = 4;
const SHF_TLS: u64 = 0x400;
/// The section stays whether anything reaches it or not.
pub(super) const SHF_RETAIN: u64 = 0x20_0000;

/// The place of a symbol another object has, of one that is a plain number, and of common storage.
pub(super) const ELSEWHERE: u16 = 0;
pub(super) const NUMBER: u16 = 0xfff1;
pub(super) const COMMON: u16 = 0xfff2;

/// How a symbol is seen: by its object alone, by all, or by all until another object has it.
pub(super) const LOCAL: u8 = 0;
pub(super) const GLOBAL: u8 = 1;
pub(super) const WEAK: u8 = 2;

pub(super) struct Rela {
    pub(super) at: u64,
    pub(super) kind: u32,
    pub(super) symbol: usize,
    pub(super) addend: i64,
}

pub(super) struct Section {
    pub(super) name: String,
    pub(super) kind: u32,
    pub(super) flags: u64,
    pub(super) size: u64,
    pub(super) align: u64,
    pub(super) bytes: Vec<u8>,
    pub(super) relocs: Vec<Rela>,
}

pub(super) struct Symbol {
    pub(super) name: String,
    /// The offset in its section, or the alignment of common storage.
    pub(super) value: u64,
    pub(super) size: u64,
    /// The section's index, or one of the places above.
    pub(super) place: u16,
    pub(super) bind: u8,
}

pub(super) struct Object {
    pub(super) name: String,
    pub(super) sections: Vec<Section>,
    pub(super) symbols: Vec<Symbol>,
}

impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({} sections)", self.name, self.sections.len())
    }
}

pub(super) fn half(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

pub(super) fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn wide(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn text(table: &[u8], at: u32) -> String {
    let bytes = table.get(at as usize..).unwrap_or_default();
    String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or_default()).into_owned()
}

impl Object {
    pub(super) fn parse(name: &str, file: &[u8]) -> Result<Self> {
        let bad = |what: &str| Error::Object { name: name.to_owned(), what: what.to_owned() };
        let short = || bad("a table runs past the end of the file");
        if !file.starts_with(b"\x7fELF\x02\x02") || file.len() < 64 {
            return Err(bad("it is not a 64-bit big-endian ELF file"));
        }
        if half(file, 16) != Some(1) || half(file, 18) != Some(21) {
            return Err(bad("it is not a relocatable object of the 64-bit PowerPC"));
        }
        let start = wide(file, 0x28).ok_or_else(short)? as usize;
        let (each, count, names) = (
            usize::from(half(file, 0x3a).ok_or_else(short)?),
            usize::from(half(file, 0x3c).ok_or_else(short)?),
            usize::from(half(file, 0x3e).ok_or_else(short)?),
        );
        if count != 0 && each < 64 {
            return Err(bad("its section headers are too short"));
        }
        // Each header: name, type, flags, offset, size, link, info, alignment.
        let mut headers = Vec::with_capacity(count);
        for n in 0..count {
            let at = start + each * n;
            let field = |offset: usize| wide(file, at + offset).ok_or_else(short);
            let (title, kind) = (word(file, at).ok_or_else(short)?, word(file, at + 4).ok_or_else(short)?);
            let (link, info) = (word(file, at + 0x28).ok_or_else(short)?, word(file, at + 0x2c).ok_or_else(short)?);
            headers.push((title, kind, field(8)?, field(0x18)? as usize, field(0x20)? as usize, link, info, field(0x30)?));
        }
        let bytes_of = |n: usize| -> Result<&[u8]> {
            let &(_, kind, _, offset, size, ..) = headers.get(n).ok_or_else(|| bad("a section that is not there is named"))?;
            if kind == SHT_NOBITS {
                return Ok(&[]);
            }
            file.get(offset..offset.saturating_add(size)).ok_or_else(|| bad("a section runs past the end of the file"))
        };
        let titles = if count == 0 { &[][..] } else { bytes_of(names)? };
        let mut sections = Vec::with_capacity(count);
        for (n, &(title, kind, flags, _, size, _, _, align)) in headers.iter().enumerate() {
            // The tables are read through their headers and need no copy.
            let keep = !matches!(kind, 2..=4);
            sections.push(Section {
                name: text(titles, title),
                kind,
                flags,
                size: size as u64,
                align: align.max(1),
                bytes: if keep { bytes_of(n)?.to_vec() } else { Vec::new() },
                relocs: Vec::new(),
            });
        }
        let mut symbols = Vec::new();
        if let Some(table) = headers.iter().position(|header| header.1 == 2) {
            let strings = bytes_of(headers[table].5 as usize)?;
            for record in bytes_of(table)?.as_chunks::<24>().0 {
                let (place, bind) = (half(record, 6).unwrap_or(0), record[4] >> 4);
                if !matches!(place, ELSEWHERE | NUMBER | COMMON) && usize::from(place) >= count {
                    return Err(bad("a symbol is in a section that is not there"));
                }
                let value = wide(record, 8).unwrap_or(0);
                if place == COMMON && (bind == LOCAL || !value.is_power_of_two()) {
                    return Err(bad("common storage that is the object's own, or aligned to no power of two"));
                }
                symbols.push(Symbol {
                    name: text(strings, word(record, 0).unwrap_or(0)),
                    value,
                    size: wide(record, 16).unwrap_or(0),
                    place,
                    bind,
                });
            }
        }
        for (n, header) in headers.iter().enumerate().filter(|(_, header)| header.1 == 4) {
            let of = header.6 as usize;
            if of >= count {
                return Err(bad("relocations of a section that is not there"));
            }
            for record in bytes_of(n)?.as_chunks::<24>().0 {
                let info = wide(record, 8).unwrap_or(0);
                let symbol = (info >> 32) as usize;
                if symbol >= symbols.len() {
                    return Err(bad("a relocation names a symbol that is not there"));
                }
                sections[of].relocs.push(Rela {
                    at: wide(record, 0).unwrap_or(0),
                    kind: info as u32,
                    symbol,
                    addend: wide(record, 16).unwrap_or(0).cast_signed(),
                });
            }
        }
        if headers.iter().any(|header| header.1 == 9) {
            return Err(bad("its relocations keep what they add in the code, a form this machine's objects do not have"));
        }
        Ok(Self { name: name.to_owned(), sections, symbols })
    }

    /// An object that has the common storage others ask for: a section and a symbol for each
    /// name, by what the largest and the most aligned asks.
    pub(super) fn of_commons(commons: &[(&str, u64, u64)]) -> Self {
        let mut made = Self { name: "common storage".to_owned(), sections: Vec::new(), symbols: Vec::new() };
        // The first section of a file is the empty one, whose index says a name is elsewhere.
        for &(name, size, align) in std::iter::once(&("", 0, 1)).chain(commons) {
            let (kind, flags) = if name.is_empty() { (0, 0) } else { (SHT_NOBITS, SHF_ALLOC | SHF_WRITE) };
            if !name.is_empty() {
                let place = made.sections.len() as u16;
                made.symbols.push(Symbol { name: name.to_owned(), value: 0, size, place, bind: GLOBAL });
            }
            made.sections.push(Section { name: format!(".bss.{name}"), kind, flags, size, align, bytes: Vec::new(), relocs: Vec::new() });
        }
        made
    }
}

/// What a section is, which says where in the program it goes. The order is that of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Class {
    Code,
    Read,
    Data,
    /// The functions to run before the program, and those after it, as doublewords.
    Starts,
    Ends,
    Descriptors,
    Contents,
    ThreadData,
    ThreadZero,
    Zero,
}

impl Section {
    /// `None` of a section that is no part of the program.
    pub(super) fn class(&self) -> Option<Class> {
        let named = |names: &[&str]| {
            names.iter().any(|name| self.name.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')))
        };
        if self.flags & SHF_ALLOC == 0 || matches!(self.kind, 2..=4) {
            return None;
        }
        let zeroed = self.kind == SHT_NOBITS;
        Some(if self.name == ".opd" {
            Class::Descriptors
        } else if self.flags & SHF_TLS != 0 {
            if zeroed { Class::ThreadZero } else { Class::ThreadData }
        } else if named(&[".toc", ".got"]) {
            Class::Contents
        } else if self.kind == SHT_INIT_ARRAY || named(&[".init_array"]) {
            Class::Starts
        } else if self.kind == SHT_FINI_ARRAY || named(&[".fini_array"]) {
            Class::Ends
        } else if self.flags & SHF_EXECINSTR != 0 {
            Class::Code
        } else if self.flags & SHF_WRITE == 0 {
            Class::Read
        } else if zeroed {
            Class::Zero
        } else {
            Class::Data
        })
    }

    /// The place among its kind of a section of functions to run: the number its name ends in,
    /// lowest first, and those with none after all that have one.
    pub(super) fn turn(&self) -> u32 {
        self.name.rsplit('.').next().and_then(|number| number.parse().ok()).unwrap_or(u32::MAX)
    }
}
