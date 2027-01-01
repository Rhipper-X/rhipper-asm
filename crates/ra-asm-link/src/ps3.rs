//! The link of a `PlayStation 3` program: relocatable 64-bit objects of the 64-bit PowerPC into
//! the ELF file the console's loader takes, linked where it runs.
//!
//! The objects are of the processor's 64-bit ABI with function descriptors: a function's name is
//! that of its descriptor in `.opd` (three doublewords: the code, the table of contents, and one
//! nothing uses), and data is reached from the table of contents in `r2`. The console keeps that
//! ABI and narrows it: an address is 32 bits. So this linker
//!
//! - writes each descriptor as the console has it, two words: the code's address and the table
//!   of contents. A name in `.opd` is the address of that pair;
//! - sends a call (`bl name`) of a function with a descriptor to the code itself, since all of a
//!   program has one table of contents;
//! - makes, for a call of a function another module exports, a stub of the shape the console's
//!   own programs have. The stub reads the address of the exporter's descriptor from a place the
//!   loader fills, keeps `r2` in the caller's frame and goes there; the `nop` after the call
//!   becomes the instruction that takes `r2` back;
//! - puts the base of the table of contents 0x8000 past where the table starts.
//!
//! What comes out, in the order it is in memory: a segment that is read and run (the file's own
//! headers, the code, the stubs, what is only read, the tables of exported and imported
//! libraries, and the two blocks of parameters) and one that is written (data, the descriptors,
//! the places the loader fills, the table of contents, each thread's own data, zeroed storage).
//! Three more segments name parts of those: each thread's own data, the parameters of the
//! process, and the parameters that say where the libraries' tables are.
//!
//! The relocations done are `R_PPC64_ADDR32`, `_ADDR64`, `_ADDR16_LO`, `_ADDR16_HI`,
//! `_ADDR16_HA`, `_ADDR16_DS`, `_ADDR16_LO_DS`, `_REL24`, `_REL14`, `_TOC`, `_TOC16`,
//! `_TOC16_LO`, `_TOC16_HI`, `_TOC16_HA`, `_TOC16_DS` and `_TOC16_LO_DS`.
//!
//! What is not here: archives, common storage, dropping what nothing reaches, a second table of
//! contents for a program whose one outgrows 64 kilobytes, the relocations of a thread's own
//! data, imported and exported variables, a module (the relocatable kind the loader moves), and
//! the sealed form a retail console asks for: what comes out is a plain, unsigned ELF file.
//!
//! The layout of the libraries' entries and of the parameters' second block is the one this
//! repository's reader of such files has (`ra-asm-format`); the fields of the process's
//! parameters, and the fields of those entries that the reader does not look at, are from public
//! documentation and unchecked.

use std::collections::HashMap;

use crate::{Duplicate, Error, Result, Undefined};

const SHT_NOBITS: u32 = 8;
const SHF_WRITE: u64 = 1;
const SHF_ALLOC: u64 = 2;
const SHF_EXECINSTR: u64 = 4;
const SHF_TLS: u64 = 0x400;

const R_NONE: u32 = 0;
const R_ADDR32: u32 = 1;
const R_ADDR16_LO: u32 = 4;
const R_ADDR16_HI: u32 = 5;
const R_ADDR16_HA: u32 = 6;
const R_REL24: u32 = 10;
const R_REL14: u32 = 11;
const R_ADDR64: u32 = 38;
const R_TOC16: u32 = 47;
const R_TOC16_LO: u32 = 48;
const R_TOC16_HI: u32 = 49;
const R_TOC16_HA: u32 = 50;
const R_TOC: u32 = 51;
const R_ADDR16_DS: u32 = 56;
const R_ADDR16_LO_DS: u32 = 57;
const R_TOC16_DS: u32 = 63;
const R_TOC16_LO_DS: u32 = 64;

/// The bytes of a descriptor in an object, and in the program.
const WIDE: u64 = 24;
const NARROW: u64 = 8;
/// The bytes of a stub.
const STUB: u64 = 32;
/// The segments of a program start at multiples of this.
const PAGE: u64 = 0x1_0000;
/// The file's header and the headers of its five segments.
const HEADERS: u64 = 64 + 5 * 56;
/// The sizes of the two blocks of parameters, and of an exported and an imported library's entry.
const PROCESS: u64 = 0x30;
const LIBRARIES: u64 = 0x40;
const EXPORTED: usize = 0x1c;
const IMPORTED: usize = 0x2c;

/// `nop`, and `ld r2, 40(r1)`, which it becomes after a call through a stub.
const NOP: u32 = 0x6000_0000;
const RESTORE: u32 = 0xe841_0028;

/// A function of another module that the program calls: the library that has it, the name the
/// objects call it by, and its number in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub library: String,
    pub symbol: String,
    pub id: u32,
}

/// A function the program lets others call: the library it is of (`None` of the program's own
/// entries, such as its start), the name of its descriptor, and its number in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub library: Option<String>,
    pub symbol: String,
    pub id: u32,
}

/// A program in the making: set what it is, add its objects, then [`Program::link`].
#[derive(Debug)]
pub struct Program {
    /// Where its first segment is linked.
    pub base: u32,
    /// The name of the descriptor it starts at.
    pub entry: String,
    /// The version of the development kit the parameters name.
    pub sdk_version: u32,
    /// The first thread's priority and the size of its stack.
    pub priority: i32,
    pub stack: u32,
    /// The size of the pages its heap is made of.
    pub heap_page: u32,
    pub imports: Vec<Import>,
    pub exports: Vec<Export>,
    objects: Vec<Object>,
}

/// A linked program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    /// The ELF file.
    pub file: Vec<u8>,
    /// The address of the descriptor it starts at.
    pub entry: u32,
    /// The base of its table of contents: what its code expects in `r2`.
    pub toc: u32,
    /// Every name that is not an object's own, with its address, by name. A function's is its
    /// descriptor's.
    pub symbols: Vec<(String, u32)>,
    /// Each imported function's name with the address of its stub.
    pub stubs: Vec<(String, u32)>,
}

impl Linked {
    /// The address of a name.
    pub fn symbol(&self, name: &str) -> Option<u32> {
        self.symbols.iter().find(|(known, _)| known == name).map(|&(_, address)| address)
    }
}

struct Rela {
    at: u64,
    kind: u32,
    symbol: usize,
    addend: i64,
}

struct Section {
    name: String,
    kind: u32,
    flags: u64,
    size: u64,
    align: u64,
    bytes: Vec<u8>,
    relocs: Vec<Rela>,
}

struct Symbol {
    name: String,
    value: u64,
    /// The section's index; zero of a name another object has, 0xfff1 of a plain number.
    place: u16,
    /// Zero of the object's own, one of a name all see, two of a weak one.
    bind: u8,
}

struct Object {
    name: String,
    sections: Vec<Section>,
    symbols: Vec<Symbol>,
}

impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({} sections)", self.name, self.sections.len())
    }
}

fn half(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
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
    fn parse(name: &str, file: &[u8]) -> Result<Self> {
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
                let place = half(record, 6).unwrap_or(0);
                if !matches!(place, 0 | 0xfff1) && usize::from(place) >= count {
                    return Err(bad("a symbol is in a section that is not there, or asks for common storage"));
                }
                symbols.push(Symbol {
                    name: text(strings, word(record, 0).unwrap_or(0)),
                    value: wide(record, 8).unwrap_or(0),
                    place,
                    bind: record[4] >> 4,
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
}

/// What a section is, which says where in the program it goes. The order is that of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    Code,
    Read,
    Data,
    Descriptors,
    Contents,
    ThreadData,
    ThreadZero,
    Zero,
}

fn class(section: &Section) -> Option<Class> {
    let named = |names: &[&str]| {
        names.iter().any(|name| section.name.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')))
    };
    if section.flags & SHF_ALLOC == 0 || matches!(section.kind, 2..=4) {
        return None;
    }
    let zeroed = section.kind == SHT_NOBITS;
    Some(if section.name == ".opd" {
        Class::Descriptors
    } else if section.flags & SHF_TLS != 0 {
        if zeroed { Class::ThreadZero } else { Class::ThreadData }
    } else if named(&[".toc", ".got"]) {
        Class::Contents
    } else if section.flags & SHF_EXECINSTR != 0 {
        Class::Code
    } else if section.flags & SHF_WRITE == 0 {
        Class::Read
    } else if zeroed {
        Class::Zero
    } else {
        Class::Data
    })
}

/// What a relocation's symbol came to.
#[derive(Clone, Copy)]
enum Found {
    /// An address, and for a function's descriptor the object, the section and the offset of the
    /// descriptor as the object has it.
    At(u64, Option<(usize, usize, u64)>),
    /// A function another module has: the stub of this number.
    Stub(usize),
}

impl Default for Program {
    fn default() -> Self {
        Self::new()
    }
}

impl Program {
    /// A program linked at the lowest address the console gives one, that starts at `_start`,
    /// with the first thread's priority and stack that the console's own programs ask for.
    pub fn new() -> Self {
        Self {
            base: 0x1_0000,
            entry: "_start".to_owned(),
            sdk_version: 0x0036_0001,
            priority: 1001,
            stack: 0x1_0000,
            heap_page: 0x10_0000,
            imports: Vec::new(),
            exports: Vec::new(),
            objects: Vec::new(),
        }
    }

    /// Adds an object, which is linked in whether anything names it or not.
    ///
    /// # Errors
    /// When the file is not a relocatable 64-bit object of the 64-bit PowerPC.
    pub fn add(&mut self, name: &str, file: &[u8]) -> Result<()> {
        self.objects.push(Object::parse(name, file)?);
        Ok(())
    }

    /// The imports by library, in the order each library is first named: the numbers of the
    /// imports of each. A stub's number is its place in that order.
    fn libraries(&self) -> Vec<(&str, Vec<usize>)> {
        let mut all: Vec<(&str, Vec<usize>)> = Vec::new();
        for (n, import) in self.imports.iter().enumerate() {
            match all.iter_mut().find(|(library, _)| *library == import.library) {
                Some((_, list)) => list.push(n),
                None => all.push((&import.library, vec![n])),
            }
        }
        all
    }

    /// The tables of the libraries, to be at `at`, with the places the loader fills at `places`:
    /// the entries of the exported ones, those of the imported ones, then what they point at.
    /// Gives the bytes, and where the imported ones' entries start within them.
    fn tables(&self, at: u32, places: u32, address_of: &dyn Fn(&str) -> u32) -> (Vec<u8>, usize) {
        let mut exported: Vec<(Option<&str>, Vec<&Export>)> = Vec::new();
        for export in &self.exports {
            match exported.iter_mut().find(|(library, _)| *library == export.library.as_deref()) {
                Some((_, list)) => list.push(export),
                None => exported.push((export.library.as_deref(), vec![export])),
            }
        }
        let imported = self.libraries();
        let split = exported.len() * EXPORTED;
        let mut out = vec![0u8; split + imported.len() * IMPORTED];
        let put = |out: &mut Vec<u8>, at: usize, value: u32| out[at..at + 4].copy_from_slice(&value.to_be_bytes());
        let put16 = |out: &mut Vec<u8>, at: usize, value: u16| out[at..at + 2].copy_from_slice(&value.to_be_bytes());
        let named = |out: &mut Vec<u8>, name: &str| {
            let place = at + out.len() as u32;
            out.extend_from_slice(name.as_bytes());
            out.push(0);
            out.resize(out.len().next_multiple_of(4), 0);
            place
        };
        for (n, (library, list)) in exported.iter().enumerate() {
            let entry = n * EXPORTED;
            out[entry] = EXPORTED as u8;
            // The attributes: the program's own entries, or a library others link with.
            put16(&mut out, entry + 4, if library.is_some() { 1 } else { 0x8000 });
            put16(&mut out, entry + 6, list.len() as u16);
            let numbers = at + out.len() as u32;
            list.iter().for_each(|export| out.extend_from_slice(&export.id.to_be_bytes()));
            let addresses = at + out.len() as u32;
            list.iter().for_each(|export| out.extend_from_slice(&address_of(&export.symbol).to_be_bytes()));
            let name = library.map_or(0, |name| named(&mut out, name));
            put(&mut out, entry + 0x10, name);
            put(&mut out, entry + 0x14, numbers);
            put(&mut out, entry + 0x18, addresses);
        }
        let mut stub = 0;
        for (n, (library, list)) in imported.iter().enumerate() {
            let entry = split + n * IMPORTED;
            out[entry] = IMPORTED as u8;
            put16(&mut out, entry + 2, 1);
            put16(&mut out, entry + 4, 9);
            put16(&mut out, entry + 6, list.len() as u16);
            let numbers = at + out.len() as u32;
            list.iter().for_each(|&import| out.extend_from_slice(&self.imports[import].id.to_be_bytes()));
            let name = named(&mut out, library);
            put(&mut out, entry + 0x10, name);
            put(&mut out, entry + 0x14, numbers);
            put(&mut out, entry + 0x18, places + 4 * stub);
            stub += list.len() as u32;
        }
        (out, split)
    }

    /// Links what was added.
    ///
    /// # Errors
    /// Names undefined or defined twice, a relocation that cannot be done, or no entry.
    #[allow(clippy::too_many_lines)]
    pub fn link(&self) -> Result<Linked> {
        // The names all objects see. A weak one gives way.
        let mut globals: HashMap<&str, (usize, usize)> = HashMap::new();
        let mut duplicates = Vec::new();
        for (o, object) in self.objects.iter().enumerate() {
            for (s, symbol) in object.symbols.iter().enumerate().filter(|(_, symbol)| symbol.bind != 0 && symbol.place != 0) {
                match globals.get(symbol.name.as_str()) {
                    Some(&(first, old)) if self.objects[first].symbols[old].bind == 1 && symbol.bind == 1 => {
                        duplicates.push(Duplicate {
                            symbol: symbol.name.clone(),
                            first: self.objects[first].name.clone(),
                            second: object.name.clone(),
                        });
                    }
                    Some(_) if symbol.bind != 1 => {}
                    _ => {
                        globals.insert(&symbol.name, (o, s));
                    }
                }
            }
        }
        if !duplicates.is_empty() {
            return Err(Error::Duplicate(duplicates));
        }
        let stub_of: HashMap<&str, usize> = self
            .libraries()
            .iter()
            .flat_map(|(_, list)| list.iter())
            .enumerate()
            .map(|(stub, &import)| (self.imports[import].symbol.as_str(), stub))
            .collect();

        // Where each section goes: class by class, object by object.
        let mut address: Vec<Vec<Option<u64>>> = self.objects.iter().map(|object| vec![None; object.sections.len()]).collect();
        let size_of = |section: &Section| match class(section) {
            Some(Class::Descriptors) => section.size / WIDE * NARROW,
            _ => section.size,
        };
        let mut place = |class_of: Class, mut at: u64| -> u64 {
            for (o, object) in self.objects.iter().enumerate() {
                for (s, section) in object.sections.iter().enumerate().filter(|(_, section)| class(section) == Some(class_of)) {
                    at = at.next_multiple_of(section.align);
                    address[o][s] = Some(at);
                    at += size_of(section);
                }
            }
            at
        };
        let base = u64::from(self.base);
        let code_end = place(Class::Code, (base + HEADERS).next_multiple_of(16));
        let stubs_at = code_end.next_multiple_of(4);
        let read_end = place(Class::Read, stubs_at + STUB * self.imports.len() as u64);
        let tables_at = read_end.next_multiple_of(4);
        let tables_size = self.tables(0, 0, &|_| 0).0.len() as u64;
        let parameters_at = (tables_at + tables_size).next_multiple_of(8);
        let read_size = parameters_at + PROCESS + LIBRARIES - base;
        let written_at = (base + read_size).next_multiple_of(PAGE);
        let data_end = place(Class::Data, written_at);
        let places_at = place(Class::Descriptors, data_end.next_multiple_of(8)).next_multiple_of(4);
        let contents_at = (places_at + 4 * self.imports.len() as u64).next_multiple_of(8);
        let contents_end = place(Class::Contents, contents_at);
        let toc = contents_at + 0x8000;
        let thread_at = contents_end.next_multiple_of(16);
        let thread_data_end = place(Class::ThreadData, thread_at);
        let thread_end = place(Class::ThreadZero, thread_data_end);
        let written_end = place(Class::Zero, thread_end);
        if written_end > u64::from(u32::MAX) {
            return Err(Error::Full { region: "the process's addresses".to_owned(), output: "the program".to_owned(), over: u32::MAX });
        }

        // What a symbol of an object comes to.
        let find = |o: usize, s: usize| -> Option<Found> {
            let (mut o, mut s) = (o, s);
            let named = &self.objects[o].symbols[s];
            if named.place == 0 || named.bind != 0 {
                if named.name == ".TOC." {
                    return Some(Found::At(toc, None));
                }
                match globals.get(named.name.as_str()) {
                    Some(&home) => (o, s) = home,
                    // The first symbol of every table is the empty one, which stands for zero.
                    None if s == 0 => return Some(Found::At(0, None)),
                    None => return stub_of.get(named.name.as_str()).map(|&stub| Found::Stub(stub)),
                }
            }
            let symbol = &self.objects[o].symbols[s];
            if symbol.place == 0xfff1 {
                return Some(Found::At(symbol.value, None));
            }
            let section = usize::from(symbol.place);
            let at = address[o][section]?;
            Some(if class(&self.objects[o].sections[section]) == Some(Class::Descriptors) {
                Found::At(at + symbol.value / WIDE * NARROW + symbol.value % WIDE, Some((o, section, symbol.value)))
            } else {
                Found::At(at + symbol.value, None)
            })
        };
        let by_name = |name: &str| globals.get(name).and_then(|&(o, s)| find(o, s));
        let address_of = |name: &str| match by_name(name) {
            Some(Found::At(address, _)) => address as u32,
            _ => 0,
        };

        let mut read = vec![0u8; read_size as usize];
        let mut written = vec![0u8; (thread_data_end - written_at) as usize];
        let mut undefined: Vec<Undefined> = Vec::new();
        for (o, object) in self.objects.iter().enumerate() {
            for (s, section) in object.sections.iter().enumerate() {
                let (Some(at), Some(class_of)) = (address[o][s], class(section)) else { continue };
                if section.kind == SHT_NOBITS {
                    continue;
                }
                if section.bytes.len() as u64 != section.size {
                    return Err(Error::Object { name: object.name.clone(), what: format!("{} is shorter than it says", section.name) });
                }
                let wrong = |at: u64, what: String| Error::Relocation {
                    object: object.name.clone(),
                    section: section.name.clone(),
                    at: at as u32,
                    what,
                };
                let mut missing = |symbol: usize| {
                    let name = &object.symbols[symbol].name;
                    if !undefined.iter().any(|u| u.symbol == *name && u.object == object.name) {
                        undefined.push(Undefined { symbol: name.clone(), object: object.name.clone(), section: section.name.clone() });
                    }
                };
                let out = if at < written_at {
                    &mut read[(at - base) as usize..][..size_of(section) as usize]
                } else {
                    &mut written[(at - written_at) as usize..][..size_of(section) as usize]
                };
                if class_of == Class::Descriptors {
                    // Of each descriptor's three doublewords, the first two become words.
                    if section.size % WIDE != 0 {
                        return Err(wrong(section.size, "descriptors that are not three doublewords each".to_owned()));
                    }
                    for reloc in &section.relocs {
                        let to = (reloc.at / WIDE * NARROW) as usize;
                        let value = match (reloc.at % WIDE, reloc.kind) {
                            (0, R_ADDR64) => match find(o, reloc.symbol) {
                                Some(Found::At(address, _)) => address.wrapping_add_signed(reloc.addend),
                                Some(Found::Stub(_)) => {
                                    return Err(wrong(reloc.at, "a descriptor of another module's function".to_owned()));
                                }
                                None => {
                                    missing(reloc.symbol);
                                    continue;
                                }
                            },
                            (8, R_TOC) => toc,
                            (_, R_NONE) | (16, _) => continue,
                            (_, kind) => return Err(wrong(reloc.at, format!("a relocation of kind {kind} in a descriptor"))),
                        };
                        out[to + (reloc.at % WIDE) as usize / 2..][..4].copy_from_slice(&(value as u32).to_be_bytes());
                    }
                    continue;
                }
                out.copy_from_slice(&section.bytes);
                for reloc in &section.relocs {
                    if reloc.kind == R_NONE {
                        continue;
                    }
                    let (place, within) = (at + reloc.at, reloc.at as usize);
                    let size = match reloc.kind {
                        R_ADDR64 | R_TOC => 8,
                        R_ADDR32 | R_REL24 | R_REL14 => 4,
                        _ => 2,
                    };
                    if within + size > out.len() {
                        return Err(wrong(reloc.at, "a relocation points past the end of its section".to_owned()));
                    }
                    let Some(found) = (if reloc.kind == R_TOC { Some(Found::At(toc, None)) } else { find(o, reloc.symbol) }) else {
                        missing(reloc.symbol);
                        continue;
                    };
                    let has = |out: &[u8]| u32::from_be_bytes(*out[within..].first_chunk().expect("the place is within the section"));
                    // A call goes to the code, not to its descriptor; of another module, to a stub.
                    let value = match (found, reloc.kind) {
                        (Found::Stub(stub), R_REL24) => {
                            if has(out) & 1 != 0 {
                                if word(out, within + 4) != Some(NOP) {
                                    let name = &object.symbols[reloc.symbol].name;
                                    return Err(wrong(reloc.at, format!("a call of {name}, of another module, with no `nop` after it")));
                                }
                                out[within + 4..within + 8].copy_from_slice(&RESTORE.to_be_bytes());
                            }
                            stubs_at + STUB * stub as u64
                        }
                        (Found::Stub(_), _) => {
                            let name = &object.symbols[reloc.symbol].name;
                            return Err(wrong(reloc.at, format!("the address of {name}, of another module, which only a call reaches")));
                        }
                        (Found::At(_, Some((home, opd, offset))), R_REL24 | R_REL14) => {
                            let code = self.objects[home].sections[opd].relocs.iter().find(|r| r.at == offset && r.kind == R_ADDR64);
                            match code.map(|code| (find(home, code.symbol), code.addend)) {
                                Some((Some(Found::At(address, _)), addend)) => address.wrapping_add_signed(addend),
                                // The code's name is defined nowhere, which the descriptor's own section says.
                                Some((None, _)) => continue,
                                _ => return Err(wrong(reloc.at, "a call of a descriptor that names no code".to_owned())),
                            }
                        }
                        (Found::At(address, _), _) => address,
                    }
                    .wrapping_add_signed(reloc.addend);
                    let from_toc = value.wrapping_sub(toc).cast_signed();
                    let fits = |value: i64| i16::try_from(value).map_err(|_| wrong(reloc.at, format!("{value:#x} does not fit 16 bits")));
                    let own = u64::from(half(out, within).unwrap_or(0) & 3);
                    let mut put16 = |value: u64| out[within..within + 2].copy_from_slice(&(value as u16).to_be_bytes());
                    match reloc.kind {
                        R_ADDR64 | R_TOC => out[within..within + 8].copy_from_slice(&value.to_be_bytes()),
                        R_ADDR32 => {
                            let narrow =
                                u32::try_from(value).map_err(|_| wrong(reloc.at, format!("{value:#x} does not fit four bytes")))?;
                            out[within..within + 4].copy_from_slice(&narrow.to_be_bytes());
                        }
                        R_REL24 | R_REL14 => {
                            let (bits, mask) = if reloc.kind == R_REL24 { (26, 0x03ff_fffc) } else { (16, 0xfffc) };
                            let distance = value.wrapping_sub(place).cast_signed();
                            if distance & 3 != 0 || !(-(1i64 << (bits - 1))..1i64 << (bits - 1)).contains(&distance) {
                                return Err(wrong(reloc.at, format!("a branch to {value:#x} does not reach from {place:#x}")));
                            }
                            let word = has(out) & !mask | distance as u32 & mask;
                            out[within..within + 4].copy_from_slice(&word.to_be_bytes());
                        }
                        R_ADDR16_LO => put16(value),
                        R_ADDR16_HI => put16(value >> 16),
                        R_ADDR16_HA => put16(value.wrapping_add(0x8000) >> 16),
                        R_TOC16 => put16(fits(from_toc)?.cast_unsigned().into()),
                        R_TOC16_LO => put16(from_toc.cast_unsigned()),
                        R_TOC16_HI => put16((from_toc >> 16).cast_unsigned()),
                        R_TOC16_HA => put16(((from_toc + 0x8000) >> 16).cast_unsigned()),
                        R_ADDR16_DS | R_ADDR16_LO_DS | R_TOC16_DS | R_TOC16_LO_DS => {
                            // The low two bits of the half are the instruction's own.
                            let held = match reloc.kind {
                                R_ADDR16_DS => fits(value.cast_signed())?.cast_unsigned().into(),
                                R_ADDR16_LO_DS => value,
                                R_TOC16_DS => fits(from_toc)?.cast_unsigned().into(),
                                _ => from_toc.cast_unsigned(),
                            };
                            if held & 3 != 0 {
                                return Err(wrong(reloc.at, format!("{value:#x} is no multiple of four")));
                            }
                            put16(held & 0xfffc | own);
                        }
                        kind => return Err(wrong(reloc.at, format!("a relocation of kind {kind}, which this linker does not do"))),
                    }
                }
            }
        }
        if !undefined.is_empty() {
            return Err(Error::Undefined(undefined));
        }
        let Some(Found::At(entry, Some(_))) = by_name(&self.entry) else {
            return Err(Error::NoEntry(self.entry.clone()));
        };
        for export in &self.exports {
            if !matches!(by_name(&export.symbol), Some(Found::At(_, Some(_)))) {
                return Err(Error::NoEntry(export.symbol.clone()));
            }
        }

        // The stubs: the place's address in `r12`, the descriptor's from there, then its two words.
        for stub in 0..self.imports.len() as u64 {
            let place = places_at + 4 * stub;
            let words = [
                0x3980_0000,
                0x658c_0000 | (place.wrapping_add(0x8000) >> 16) as u32 & 0xffff,
                0x818c_0000 | place as u32 & 0xffff,
                0xf841_0028,
                0x800c_0000,
                0x804c_0004,
                0x7c09_03a6,
                0x4e80_0420,
            ];
            for (n, word) in words.iter().enumerate() {
                read[(stubs_at + STUB * stub - base) as usize + 4 * n..][..4].copy_from_slice(&word.to_be_bytes());
            }
        }
        let (tables, split) = self.tables(tables_at as u32, places_at as u32, &address_of);
        read[(tables_at - base) as usize..][..tables.len()].copy_from_slice(&tables);
        let entries_end = (split + self.libraries().len() * IMPORTED) as u64;
        let process =
            [PROCESS as u32, 0x13bc_c5f6, 0x0033_0000, self.sdk_version, self.priority.cast_unsigned(), self.stack, self.heap_page];
        let libraries =
            [LIBRARIES, 0x1b43_4cec, 4, 0, tables_at, tables_at + split as u64, tables_at + split as u64, tables_at + entries_end];
        let parameters = process.iter().copied().chain([0; 5]).chain(libraries.iter().map(|&value| value as u32));
        for (n, value) in parameters.enumerate() {
            read[(parameters_at - base) as usize + 4 * n..][..4].copy_from_slice(&value.to_be_bytes());
        }

        // The file: its header, the segments' headers, and the two segments' bytes.
        let written_offset = read_size.next_multiple_of(PAGE);
        let thread_offset = written_offset + (thread_at - written_at);
        let segments: [[u64; 7]; 5] = [
            [1, 5, 0, base, read_size, read_size, PAGE],
            [1, 6, written_offset, written_at, written.len() as u64, written_end - written_at, PAGE],
            [7, 4, thread_offset, thread_at, thread_data_end - thread_at, thread_end - thread_at, 16],
            [0x6000_0001, 0, parameters_at - base, parameters_at, PROCESS, PROCESS, 8],
            [0x6000_0002, 0, parameters_at + PROCESS - base, parameters_at + PROCESS, LIBRARIES, LIBRARIES, 4],
        ];
        let mut head = vec![0x7f, b'E', b'L', b'F', 2, 2, 1, 0x66, 0, 0, 0, 0, 0, 0, 0, 0];
        head.extend_from_slice(&[0, 2, 0, 21, 0, 0, 0, 1]);
        for value in [entry, 64, 0] {
            head.extend_from_slice(&value.to_be_bytes());
        }
        head.extend_from_slice(&[0; 4]);
        for value in [64u16, 56, 5, 0, 0, 0] {
            head.extend_from_slice(&value.to_be_bytes());
        }
        for [kind, flags, offset, at, in_file, in_memory, align] in segments {
            head.extend_from_slice(&(kind as u32).to_be_bytes());
            head.extend_from_slice(&(flags as u32).to_be_bytes());
            for value in [offset, at, at, in_file, in_memory, align] {
                head.extend_from_slice(&value.to_be_bytes());
            }
        }
        read[..head.len()].copy_from_slice(&head);
        let mut file = read;
        if !written.is_empty() {
            file.resize(written_offset as usize, 0);
            file.extend_from_slice(&written);
        }

        let mut symbols: Vec<(String, u32)> = globals
            .keys()
            .filter_map(|&name| match by_name(name) {
                Some(Found::At(address, _)) => Some((name.to_owned(), address as u32)),
                _ => None,
            })
            .collect();
        symbols.sort();
        let mut stubs: Vec<(String, u32)> =
            stub_of.iter().map(|(&name, &stub)| (name.to_owned(), (stubs_at + STUB * stub as u64) as u32)).collect();
        stubs.sort_by_key(|&(_, address)| address);
        Ok(Linked { file, entry: entry as u32, toc: toc as u32, symbols, stubs })
    }
}
