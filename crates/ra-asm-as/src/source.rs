//! A source text to an object: its sections' bytes, the symbols its labels define, and the places
//! that name a symbol the assembler could not fill in.

use std::fmt;

use crate::reloc::RelocKind;
use crate::text::{self, Expr};
use crate::{Cpu, Error};

/// What a source text assembles to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub cpu: Cpu,
    /// The sections, in the order the source first names them.
    pub sections: Vec<Section>,
    /// The labels, in the order the source defines them.
    pub symbols: Vec<Symbol>,
}

/// A run of bytes the linker places as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub bytes: Vec<u8>,
    /// The section starts at a multiple of this: four, or more when an `.align` asks for more.
    pub align: u64,
    /// The places whose bytes wait for a symbol's address, in the order of the source.
    pub relocs: Vec<Reloc>,
}

/// A label: a name for an offset in a section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// The section's place in [`Object::sections`].
    pub section: usize,
    pub offset: u64,
    /// Whether `.global` names it, so other objects may refer to it.
    pub global: bool,
}

/// A place that names a symbol: the bytes at `offset` of its section hold, in the way of `kind`,
/// the symbol's address with `addend` added. The bytes have zero where the address goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reloc {
    pub offset: u64,
    pub kind: RelocKind,
    pub symbol: String,
    pub addend: i64,
}

/// A line that does not assemble, counted from one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    pub line: usize,
    pub error: Error,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.error)
    }
}

impl std::error::Error for SourceError {}

/// The `size` bytes at `at`, in the byte order.
fn read(bytes: &[u8], at: usize, size: usize, big_endian: bool) -> u32 {
    let place = &bytes[at..at + size];
    let fold = |word: u32, &byte: &u8| (word << 8) | u32::from(byte);
    if big_endian { place.iter().fold(0, fold) } else { place.iter().rev().fold(0, fold) }
}

fn write(bytes: &mut [u8], at: usize, size: usize, big_endian: bool, word: u32) {
    for n in 0..size {
        let shift = 8 * if big_endian { size - 1 - n } else { n };
        bytes[at + n] = (word >> shift) as u8;
    }
}

impl Object {
    /// The label named `name`.
    pub fn symbol(&self, name: &str) -> Option<&Symbol> {
        self.symbols.iter().find(|symbol| symbol.name == name)
    }

    /// The symbols the relocations name and no label defines, each once, in the order met.
    pub fn undefined(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for reloc in self.sections.iter().flat_map(|section| &section.relocs) {
            if self.symbol(&reloc.symbol).is_none() && !names.contains(&reloc.symbol.as_str()) {
                names.push(&reloc.symbol);
            }
        }
        names
    }

    /// The object as one program at `base`: its sections one after another, each at the next
    /// multiple of its alignment, and every relocation filled in. Refused when a relocation names
    /// a symbol no label defines or an address out of its reach. A program of several objects is
    /// the linker's to lay out.
    pub fn image(&self, base: u64) -> Result<Vec<u8>, Error> {
        let mut image = Vec::new();
        let mut starts = Vec::with_capacity(self.sections.len());
        for section in &self.sections {
            let start = (base + image.len() as u64).next_multiple_of(section.align.max(1));
            image.resize((start - base) as usize, 0);
            image.extend_from_slice(&section.bytes);
            starts.push(start);
        }
        let big_endian = self.cpu.big_endian();
        // The base of a 64-bit PowerPC program's table of contents: 0x8000 past the start of
        // `.toc`, or of the program when it has no such section.
        let toc = self.sections.iter().position(|section| section.name == ".toc").map_or(base, |at| starts[at]) + 0x8000;
        for (section, &start) in self.sections.iter().zip(&starts) {
            for reloc in &section.relocs {
                let place = start + reloc.offset;
                let (at, size) = ((place - base) as usize, reloc.kind.size());
                if reloc.kind == RelocKind::PpcTocBase {
                    image[at..at + 8].copy_from_slice(&toc.to_be_bytes());
                    continue;
                }
                let symbol = self.symbol(&reloc.symbol).ok_or_else(|| Error::Symbol(reloc.symbol.clone()))?;
                let mut value = (starts[symbol.section] + symbol.offset).wrapping_add_signed(reloc.addend);
                if reloc.kind == RelocKind::Abs64 {
                    let bytes = if big_endian { value.to_be_bytes() } else { value.to_le_bytes() };
                    image[at..at + 8].copy_from_slice(&bytes);
                    continue;
                }
                if reloc.kind.from_toc() {
                    value = value.wrapping_sub(toc);
                }
                // A call of a function by its descriptor goes to the code the descriptor's first
                // doubleword names, as a linker of such programs makes it.
                if reloc.kind == RelocKind::PpcRel24 && self.sections[symbol.section].name == ".opd" {
                    let entry = self.sections[symbol.section]
                        .relocs
                        .iter()
                        .find(|entry| entry.kind == RelocKind::Abs64 && entry.offset == symbol.offset)
                        .and_then(|entry| self.symbol(&entry.symbol).map(|code| (code, entry.addend)));
                    if let Some((code, addend)) = entry {
                        value = (starts[code.section] + code.offset).wrapping_add_signed(addend).wrapping_add_signed(reloc.addend);
                    }
                }
                let word = reloc.kind.apply(read(&image, at, size, big_endian), place, value)?;
                write(&mut image, at, size, big_endian, word);
            }
        }
        Ok(image)
    }
}

/// What a section's name says it is, as a linker reads it from an ELF file: its type and flags.
/// The source has no other way to say it. `.bss` and `.sbss` (and `.bss.x`) are zeroed storage
/// while they hold only zeros, `.data`, `.sdata` and the tables of constructors are written to,
/// `.rodata` and `.eh_frame` are read, and every other name is code.
fn elf_kind(section: &Section) -> (u32, u32) {
    const PROGBITS: u32 = 1;
    const NOBITS: u32 = 8;
    const WRITE: u32 = 1;
    const ALLOC: u32 = 2;
    const EXEC: u32 = 4;
    let is = |names: &[&str]| {
        names.iter().any(|name| section.name.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')))
    };
    if is(&[".bss", ".sbss"]) {
        let empty = section.relocs.is_empty() && section.bytes.iter().all(|&byte| byte == 0);
        (if empty { NOBITS } else { PROGBITS }, ALLOC | WRITE)
    } else if is(&[".data", ".sdata", ".ctors", ".dtors", ".init_array", ".fini_array", ".opd", ".toc", ".got"]) {
        (PROGBITS, ALLOC | WRITE)
    } else if is(&[".rodata", ".eh_frame", ".lit4", ".lit8"]) {
        (PROGBITS, ALLOC)
    } else {
        (PROGBITS, ALLOC | EXEC)
    }
}

/// The number an ELF file of the machine has for a relocation, and what is added to the addend:
/// where the assembler's kind counts a distance from four bytes past the place, the file's kind
/// counts it from the place and carries the four in the addend.
// A table by machine: two machines' rows that hold the same numbers stay two rows.
#[allow(clippy::match_same_arms)]
fn elf_reloc(cpu: Cpu, kind: RelocKind) -> Option<(u8, i64)> {
    Some(match (cpu, kind) {
        (Cpu::Mips(_), RelocKind::Abs32) => (2, 0),
        (Cpu::Mips(_), RelocKind::MipsJump26) => (4, 0),
        (Cpu::Mips(_), RelocKind::MipsHi16) => (5, 0),
        (Cpu::Mips(_), RelocKind::MipsLo16) => (6, 0),
        (Cpu::Mips(_), RelocKind::MipsBranch16) => (10, -4),
        (Cpu::Sh4(_), RelocKind::Abs32) => (1, 0),
        (Cpu::Sh4(_), RelocKind::ShBranch8) => (3, -4),
        (Cpu::Sh4(_), RelocKind::ShBranch12) => (4, -4),
        (Cpu::Sh4(_), RelocKind::ShLong8) => (5, -4),
        (Cpu::Sh4(_), RelocKind::ShWord8) => (6, -4),
        (Cpu::Ppc(_), RelocKind::Abs32) => (1, 0),
        (Cpu::Ppc(_), RelocKind::PpcAbs24) => (2, 0),
        (Cpu::Ppc(_), RelocKind::PpcLo16) => (4, 0),
        (Cpu::Ppc(_), RelocKind::PpcHi16) => (5, 0),
        (Cpu::Ppc(_), RelocKind::PpcHa16) => (6, 0),
        (Cpu::Ppc(_), RelocKind::PpcAbs14) => (7, 0),
        (Cpu::Ppc(_), RelocKind::PpcRel24) => (10, 0),
        (Cpu::Ppc(_), RelocKind::PpcRel14) => (11, 0),
        (Cpu::Arm(_), RelocKind::Abs32) => (2, 0),
        (Cpu::Arm(_), RelocKind::ArmLiteral12) => (4, -8),
        (Cpu::Arm(_), RelocKind::ThumbCall22 | RelocKind::ThumbBlx22) => (10, -4),
        (Cpu::Arm(_), RelocKind::ThumbPc8) => (11, -4),
        (Cpu::Arm(_), RelocKind::ArmBlx24) => (28, -8),
        (Cpu::Arm(_), RelocKind::ArmBranch24) => (29, -8),
        (Cpu::Arm(_), RelocKind::ArmAdr) => (58, -8),
        (Cpu::Arm(_), RelocKind::ThumbBranch11) => (102, -4),
        (Cpu::Arm(_), RelocKind::ThumbBranch8) => (103, -4),
        _ => return None,
    })
}

/// Adds a name to a table of names and gives its offset there.
fn name(table: &mut Vec<u8>, name: &str) -> u32 {
    let at = table.len() as u32;
    table.extend_from_slice(name.as_bytes());
    table.push(0);
    at
}

/// The type of a section of relocations that carry their addends, and the flag that says its
/// header names the section they are of.
const RELA: u32 = 4;
const INFO_LINK: u32 = 0x40;

impl Object {
    /// The object as a relocatable 32-bit ELF file, in the machine's byte order: what a linker
    /// reads. Each section comes with its type and flags by its name (`.bss` zeroed storage,
    /// `.data` written to, `.rodata` read, any other name code), its relocations carry their
    /// addends (`.rela`), the labels are local symbols unless `.global` names them, and a name no
    /// label defines is an undefined global one.
    ///
    /// The relocation numbers are the ELF supplements' of each processor: `R_MIPS_32`, `_26`,
    /// `_HI16`, `_LO16` and `_PC16`; `R_SH_DIR32`, `_DIR8WPN`, `_IND12W`, `_DIR8WPL` and
    /// `_DIR8WPZ`. A distance the processor counts from four bytes past the instruction has `-4`
    /// in its addend. The header's processor flags are zero.
    ///
    /// Refused when an offset or an addend is no 32-bit number.
    pub fn to_elf(&self) -> Result<Vec<u8>, Error> {
        let big = self.cpu.big_endian();
        let put16 = |out: &mut Vec<u8>, value: u16| out.extend_from_slice(&if big { value.to_be_bytes() } else { value.to_le_bytes() });
        let put32 = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&if big { value.to_be_bytes() } else { value.to_le_bytes() });
        let narrow = |value: u64| u32::try_from(value).map_err(|_| Error::Range(format!("{value:#x} is no 32-bit offset")));

        // The symbols: the empty one, the local labels, the global ones, the names left undefined.
        // `index` is where each label went, and where each undefined name is.
        let mut strings = vec![0];
        let mut symbols = vec![0; 16];
        let mut index = vec![0u32; self.symbols.len()];
        let mut count = 1;
        let mut locals = 1;
        for global in [false, true] {
            for (at, symbol) in self.symbols.iter().enumerate().filter(|(_, symbol)| symbol.global == global) {
                put32(&mut symbols, name(&mut strings, &symbol.name));
                put32(&mut symbols, narrow(symbol.offset)?);
                put32(&mut symbols, 0);
                symbols.extend_from_slice(&[u8::from(global) << 4, 0]);
                put16(&mut symbols, symbol.section as u16 + 1);
                index[at] = count;
                count += 1;
            }
            if !global {
                locals = count;
            }
        }
        let undefined = self.undefined();
        for &symbol in &undefined {
            put32(&mut symbols, name(&mut strings, symbol));
            symbols.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 1 << 4, 0, 0, 0]);
        }
        let symbol_of = |named: &str| match self.symbols.iter().position(|symbol| symbol.name == named) {
            Some(at) => index[at],
            None => count + undefined.iter().position(|&name| name == named).unwrap_or(0) as u32,
        };

        // Every section as its header's fields and its bytes: the source's, the relocations of
        // each that has some, then the three tables. A header is the ten words of the format,
        // the name and the offset filled in as the file is laid out.
        let mut all: Vec<(String, [u32; 10], Vec<u8>)> = Vec::new();
        for section in &self.sections {
            let (kind, flags) = elf_kind(section);
            let bytes = if kind == 8 { Vec::new() } else { section.bytes.clone() };
            let header = [0, kind, flags, 0, 0, narrow(section.bytes.len() as u64)?, 0, 0, narrow(section.align)?, 0];
            all.push((section.name.clone(), header, bytes));
        }
        let symtab = (1 + self.sections.len() + self.sections.iter().filter(|section| !section.relocs.is_empty()).count()) as u32;
        for (at, section) in self.sections.iter().enumerate().filter(|(_, section)| !section.relocs.is_empty()) {
            let mut records = Vec::new();
            for reloc in &section.relocs {
                let (number, more) = elf_reloc(self.cpu, reloc.kind)
                    .ok_or_else(|| Error::Operands(format!("a relocation of the kind {:?}, which is not of this machine", reloc.kind)))?;
                let addend = i32::try_from(reloc.addend + more)
                    .map_err(|_| Error::Range(format!("{} is more than a relocation adds to `{}`", reloc.addend, reloc.symbol)))?;
                put32(&mut records, narrow(reloc.offset)?);
                put32(&mut records, (symbol_of(&reloc.symbol) << 8) | u32::from(number));
                put32(&mut records, addend.cast_unsigned());
            }
            let header = [0, RELA, INFO_LINK, 0, 0, records.len() as u32, symtab, at as u32 + 1, 4, 12];
            all.push((format!(".rela{}", section.name), header, records));
        }
        all.push((".symtab".to_owned(), [0, 2, 0, 0, 0, symbols.len() as u32, symtab + 1, locals, 4, 16], symbols));
        all.push((".strtab".to_owned(), [0, 3, 0, 0, 0, strings.len() as u32, 0, 0, 1, 0], strings));
        let mut titles = vec![0];
        for (title, header, _) in &mut all {
            header[0] = name(&mut titles, title);
        }
        let title = name(&mut titles, ".shstrtab");
        all.push((String::new(), [title, 3, 0, 0, 0, titles.len() as u32, 0, 0, 1, 0], titles));

        let mut out = vec![0; 52];
        for (_, header, bytes) in &mut all {
            out.resize(out.len().next_multiple_of(header[8].max(1) as usize), 0);
            header[4] = narrow(out.len() as u64)?;
            out.extend_from_slice(bytes);
        }
        out.resize(out.len().next_multiple_of(4), 0);
        let headers_at = narrow(out.len() as u64)?;
        out.extend_from_slice(&[0; 40]);
        for field in all.iter().flat_map(|(_, header, _)| header) {
            put32(&mut out, *field);
        }
        let machine = match self.cpu {
            Cpu::Mips(_) => 8,
            Cpu::Sh4(_) => 42,
            Cpu::Ppc(_) => 20,
            Cpu::Arm(_) => 40,
        };
        let mut head = vec![0x7f, b'E', b'L', b'F', 1, if big { 2 } else { 1 }, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        put16(&mut head, 1);
        put16(&mut head, machine);
        for word in [1, 0, 0, headers_at, 0] {
            put32(&mut head, word);
        }
        for half in [52, 0, 0, 40, all.len() + 1, all.len()] {
            put16(&mut head, half as u16);
        }
        out[..52].copy_from_slice(&head);
        Ok(out)
    }

    /// The object as a relocatable 64-bit ELF file of the 64-bit PowerPC, the high byte first,
    /// in the first version of that processor's ABI: a function is named by its descriptor in
    /// `.opd`. The sections, the symbols and the `.rela` sections are as [`Object::to_elf`]
    /// makes them, with the wider records of the 64-bit format.
    ///
    /// The relocation numbers are the ELF supplement's: `R_PPC64_ADDR32` and `_ADDR64`,
    /// `_REL24` and `_REL14`, `_ADDR24` and `_ADDR14`, `_ADDR16_LO`, `_HI`, `_HA` and `_LO_DS`,
    /// `_TOC16_LO`, `_HA` and `_LO_DS`, and `_TOC`. One of a half of an address is of the two
    /// bytes that hold it, two past the instruction's first.
    ///
    /// Refused for any other machine than a PowerPC with the doubleword instructions.
    pub fn to_elf64(&self) -> Result<Vec<u8>, Error> {
        if !matches!(self.cpu, Cpu::Ppc(ppc) if ppc.doubleword) {
            return Err(Error::Operands("a 64-bit object of a machine that is not the 64-bit PowerPC".to_owned()));
        }
        let put16 = |out: &mut Vec<u8>, value: u16| out.extend_from_slice(&value.to_be_bytes());
        let put32 = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&value.to_be_bytes());
        let put64 = |out: &mut Vec<u8>, value: u64| out.extend_from_slice(&value.to_be_bytes());

        // The symbols, in the order of the 32-bit file: the empty one, the local labels, the
        // global ones, the names left undefined. A record is 24 bytes.
        let mut strings = vec![0];
        let mut symbols = vec![0; 24];
        let mut index = vec![0u32; self.symbols.len()];
        let mut count = 1;
        let mut locals = 1;
        for global in [false, true] {
            for (at, symbol) in self.symbols.iter().enumerate().filter(|(_, symbol)| symbol.global == global) {
                put32(&mut symbols, name(&mut strings, &symbol.name));
                symbols.extend_from_slice(&[u8::from(global) << 4, 0]);
                put16(&mut symbols, symbol.section as u16 + 1);
                put64(&mut symbols, symbol.offset);
                put64(&mut symbols, 0);
                index[at] = count;
                count += 1;
            }
            if !global {
                locals = count;
            }
        }
        let undefined = self.undefined();
        for &symbol in &undefined {
            put32(&mut symbols, name(&mut strings, symbol));
            symbols.extend_from_slice(&[1 << 4, 0, 0, 0]);
            symbols.extend_from_slice(&[0; 16]);
        }
        let symbol_of = |named: &str| match self.symbols.iter().position(|symbol| symbol.name == named) {
            Some(at) => index[at],
            None => count + undefined.iter().position(|&name| name == named).unwrap_or(0) as u32,
        };

        // A header's fields: name, type, flags, address, offset, size, link, info, alignment,
        // and the size of a record.
        let mut all: Vec<(String, [u64; 10], Vec<u8>)> = Vec::new();
        for section in &self.sections {
            let (kind, flags) = elf_kind(section);
            let bytes = if kind == 8 { Vec::new() } else { section.bytes.clone() };
            let header = [0, u64::from(kind), u64::from(flags), 0, 0, section.bytes.len() as u64, 0, 0, section.align, 0];
            all.push((section.name.clone(), header, bytes));
        }
        let symtab = (1 + self.sections.len() + self.sections.iter().filter(|section| !section.relocs.is_empty()).count()) as u64;
        for (at, section) in self.sections.iter().enumerate().filter(|(_, section)| !section.relocs.is_empty()) {
            let mut records = Vec::new();
            for reloc in &section.relocs {
                // The number, and where in the instruction the bytes it is of start.
                let (number, within): (u32, u64) = match reloc.kind {
                    RelocKind::Abs32 => (1, 0),
                    RelocKind::PpcAbs24 => (2, 0),
                    RelocKind::PpcLo16 => (4, 2),
                    RelocKind::PpcHi16 => (5, 2),
                    RelocKind::PpcHa16 => (6, 2),
                    RelocKind::PpcAbs14 => (7, 0),
                    RelocKind::PpcRel24 => (10, 0),
                    RelocKind::PpcRel14 => (11, 0),
                    RelocKind::Abs64 => (38, 0),
                    RelocKind::PpcToc16Lo => (48, 2),
                    RelocKind::PpcToc16Ha => (50, 2),
                    RelocKind::PpcTocBase => (51, 0),
                    RelocKind::PpcLo16Ds => (57, 2),
                    RelocKind::PpcToc16LoDs => (64, 2),
                    kind => return Err(Error::Operands(format!("a relocation of the kind {kind:?}, which is not of this machine"))),
                };
                put64(&mut records, reloc.offset + within);
                put64(&mut records, (u64::from(symbol_of(&reloc.symbol)) << 32) | u64::from(number));
                put64(&mut records, reloc.addend.cast_unsigned());
            }
            let header = [0, u64::from(RELA), u64::from(INFO_LINK), 0, 0, records.len() as u64, symtab, at as u64 + 1, 8, 24];
            all.push((format!(".rela{}", section.name), header, records));
        }
        all.push((".symtab".to_owned(), [0, 2, 0, 0, 0, symbols.len() as u64, symtab + 1, u64::from(locals), 8, 24], symbols));
        all.push((".strtab".to_owned(), [0, 3, 0, 0, 0, strings.len() as u64, 0, 0, 1, 0], strings));
        let mut titles = vec![0];
        for (title, header, _) in &mut all {
            header[0] = u64::from(name(&mut titles, title));
        }
        let title = u64::from(name(&mut titles, ".shstrtab"));
        all.push((String::new(), [title, 3, 0, 0, 0, titles.len() as u64, 0, 0, 1, 0], titles));
        if all.len() + 1 >= 0xff00 {
            return Err(Error::Range(format!("{} sections are more than the file's header counts", all.len() + 1)));
        }

        let mut out = vec![0; 64];
        for (_, header, bytes) in &mut all {
            out.resize(out.len().next_multiple_of(header[8].max(1) as usize), 0);
            header[4] = out.len() as u64;
            out.extend_from_slice(bytes);
        }
        out.resize(out.len().next_multiple_of(8), 0);
        let headers_at = out.len() as u64;
        out.extend_from_slice(&[0; 64]);
        for (_, header, _) in &all {
            put32(&mut out, header[0] as u32);
            put32(&mut out, header[1] as u32);
            for field in &header[2..6] {
                put64(&mut out, *field);
            }
            put32(&mut out, header[6] as u32);
            put32(&mut out, header[7] as u32);
            put64(&mut out, header[8]);
            put64(&mut out, header[9]);
        }
        let mut head = vec![0x7f, b'E', b'L', b'F', 2, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        put16(&mut head, 1);
        put16(&mut head, 21);
        put32(&mut head, 1);
        put64(&mut head, 0);
        put64(&mut head, 0);
        put64(&mut head, headers_at);
        // The flags: the first version of the ABI.
        put32(&mut head, 1);
        for half in [64, 0, 0, 64, all.len() + 1, all.len()] {
            put16(&mut head, half as u16);
        }
        out[..64].copy_from_slice(&head);
        Ok(out)
    }
}

/// A place that waits for the end of the source, when every label is known.
struct Pending {
    line: usize,
    section: usize,
    reloc: Reloc,
}

/// The object as the lines fill it.
struct Unit {
    cpu: Cpu,
    sections: Vec<Section>,
    /// The section the lines go to; `.text` once a line needs one and none is chosen.
    current: Option<usize>,
    symbols: Vec<Symbol>,
    globals: Vec<String>,
    pending: Vec<Pending>,
}

/// The line without its comment. A comment does not start inside a string.
fn without_comment(cpu: Cpu, line: &str) -> &str {
    let own = match cpu {
        Cpu::Mips(_) | Cpu::Ppc(_) => '#',
        Cpu::Sh4(_) => '!',
        Cpu::Arm(_) => '@',
    };
    let (mut quoted, mut escaped) = (false, false);
    for (at, c) in line.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
        } else if c == '"' {
            quoted = true;
        } else if c == ';' || c == own || line[at..].starts_with("//") {
            return &line[..at];
        }
    }
    line
}

/// The bytes of the strings of `.ascii`: each in double quotes, with commas between them.
fn strings(operands: &str) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut rest = operands.trim();
    loop {
        let mut chars = rest.strip_prefix('"')?.char_indices();
        let mut bytes = Vec::new();
        let end = loop {
            let (at, c) = chars.next()?;
            match c {
                '"' => break at,
                '\\' => match chars.next()?.1 {
                    'n' => bytes.push(b'\n'),
                    't' => bytes.push(b'\t'),
                    'r' => bytes.push(b'\r'),
                    '0' => bytes.push(0),
                    'x' => {
                        let digits: String = [chars.next()?.1, chars.next()?.1].iter().collect();
                        bytes.push(u8::from_str_radix(&digits, 16).ok()?);
                    }
                    other @ ('\\' | '"' | '\'') => bytes.push(other as u8),
                    _ => return None,
                },
                _ => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            }
        };
        out.push(bytes);
        // Past the opening quote and the closing one.
        rest = rest[end + 2..].trim_start();
        if rest.is_empty() {
            return Some(out);
        }
        rest = rest.strip_prefix(',')?.trim_start();
    }
}

impl Unit {
    fn section(&mut self) -> usize {
        match self.current {
            Some(at) => at,
            None => self.enter(".text"),
        }
    }

    /// Makes the section named `name` the current one, a new one when the source has not named it.
    fn enter(&mut self, name: &str) -> usize {
        let at = self.sections.iter().position(|section| section.name == name).unwrap_or_else(|| {
            self.sections.push(Section { name: name.to_owned(), bytes: Vec::new(), align: 4, relocs: Vec::new() });
            self.sections.len() - 1
        });
        self.current = Some(at);
        at
    }

    fn bytes(&mut self) -> &mut Vec<u8> {
        let at = self.section();
        &mut self.sections[at].bytes
    }

    /// Writes the low `size` bytes of `value` in the machine's byte order.
    fn emit(&mut self, value: u64, size: usize) {
        if self.cpu.big_endian() {
            self.bytes().extend_from_slice(&value.to_be_bytes()[8 - size..]);
        } else {
            self.bytes().extend_from_slice(&value.to_le_bytes()[..size]);
        }
    }

    /// Leaves the bytes just written, `size` of them, to wait for `symbol`.
    fn wait(&mut self, line: usize, size: usize, kind: RelocKind, symbol: String, addend: i64) {
        let section = self.section();
        let offset = (self.sections[section].bytes.len() - size) as u64;
        self.pending.push(Pending { line, section, reloc: Reloc { offset, kind, symbol, addend } });
    }

    fn label(&mut self, name: &str) -> Result<(), Error> {
        if self.symbols.iter().any(|symbol| symbol.name == name) {
            return Err(Error::Duplicate(name.to_owned()));
        }
        let section = self.section();
        let offset = self.sections[section].bytes.len() as u64;
        self.symbols.push(Symbol { name: name.to_owned(), section, offset, global: false });
        Ok(())
    }

    /// Pads the section with zero to a multiple of `to`, a power of two.
    fn align(&mut self, to: u64) {
        let section = self.section();
        let section = &mut self.sections[section];
        section.align = section.align.max(to);
        let len = (section.bytes.len() as u64).next_multiple_of(to);
        section.bytes.resize(len as usize, 0);
    }

    /// The numbers of a data directive, `size` bytes each.
    fn data(&mut self, line: usize, operands: &str, size: usize) -> Result<(), Error> {
        let operands = text::operands(operands);
        if operands.is_empty() {
            return Err(Error::Directive("a data directive with no value".to_owned()));
        }
        for operand in operands {
            // The base of the table of contents, in a function's descriptor.
            if let Some(name) = operand.strip_suffix("@tocbase").filter(|name| size == 8 && text::is_name(name)) {
                self.emit(0, size);
                self.wait(line, size, RelocKind::PpcTocBase, name.to_owned(), 0);
                continue;
            }
            match text::expr(operand).ok_or_else(|| Error::Directive(operand.to_owned()))? {
                Expr::Num(value) => {
                    let bits = 8 * size as u32;
                    // A value may be written signed or unsigned.
                    if bits < 64 && !(-(1i64 << (bits - 1))..(1i64 << bits)).contains(&value) {
                        return Err(Error::Range(format!("{value} does not fit {size} bytes")));
                    }
                    self.emit(value as u64, size);
                }
                Expr::Sym { name, addend } if size == 4 => {
                    self.emit(0, size);
                    self.wait(line, size, RelocKind::Abs32, name, addend);
                }
                Expr::Sym { name, addend } if size == 8 => {
                    self.emit(0, size);
                    self.wait(line, size, RelocKind::Abs64, name, addend);
                }
                Expr::Sym { name, .. } => return Err(Error::Symbol(name)),
            }
        }
        Ok(())
    }

    fn directive(&mut self, line: usize, rest: &str) -> Result<(), Error> {
        let (name, operands) = text::mnemonic(rest);
        let bad = || Error::Directive(rest.to_owned());
        let count = |text: &str| text::number(text).and_then(|n| usize::try_from(n).ok()).ok_or_else(bad);
        match name {
            ".text" | ".data" | ".rodata" | ".bss" => {
                self.enter(name);
            }
            ".section" => {
                let named = text::operands(operands).first().copied().filter(|name| text::is_name(name)).ok_or_else(bad)?;
                self.enter(named);
            }
            ".global" | ".globl" => {
                for symbol in text::operands(operands) {
                    if !text::is_name(symbol) {
                        return Err(bad());
                    }
                    self.globals.push(symbol.to_owned());
                }
            }
            ".byte" => self.data(line, operands, 1)?,
            ".half" | ".short" => self.data(line, operands, 2)?,
            ".word" | ".long" | ".int" => self.data(line, operands, 4)?,
            ".quad" => self.data(line, operands, 8)?,
            ".ascii" | ".asciz" | ".string" => {
                for string in strings(operands).ok_or_else(bad)? {
                    self.bytes().extend_from_slice(&string);
                    if name != ".ascii" {
                        self.bytes().push(0);
                    }
                }
            }
            ".align" => {
                let power = count(operands).ok().filter(|&n| n <= 16).ok_or_else(bad)?;
                self.align(1 << power);
            }
            ".balign" => {
                let to = count(operands).ok().filter(|&n| n.is_power_of_two() && n <= 1 << 16).ok_or_else(bad)?;
                self.align(to as u64);
            }
            ".space" | ".skip" => {
                let operands = text::operands(operands);
                let (len, fill) = match operands[..] {
                    [len] => (count(len)?, 0),
                    [len, fill] => (count(len)?, text::number(fill).ok_or_else(bad)? as u8),
                    _ => return Err(bad()),
                };
                let end = self.bytes().len() + len;
                self.bytes().resize(end, fill);
            }
            _ => return Err(bad()),
        }
        Ok(())
    }

    fn line(&mut self, number: usize, line: &str) -> Result<(), Error> {
        let mut rest = without_comment(self.cpu, line).trim();
        while let Some((head, tail)) = rest.split_once(':') {
            if !text::is_name(head.trim()) {
                break;
            }
            self.label(head.trim())?;
            rest = tail.trim();
        }
        if rest.is_empty() {
            return Ok(());
        }
        if rest.starts_with('.') {
            return self.directive(number, rest);
        }
        let (at, width) = (self.bytes().len(), self.cpu.width());
        if at % width != 0 {
            return Err(Error::Range(format!("an instruction at the offset {at:#x}, which is no multiple of {width}")));
        }
        let (word, fixup) = self.cpu.encode(rest, at as u64)?;
        self.emit(u64::from(word), width);
        if let Some(fixup) = fixup {
            self.wait(number, width, fixup.kind, fixup.symbol, fixup.addend);
        }
        Ok(())
    }

    /// Fills in the places that name a label of their own section by its distance, and leaves the
    /// rest as relocations.
    fn finish(mut self) -> Result<Object, SourceError> {
        let big_endian = self.cpu.big_endian();
        for Pending { line, section, reloc } in std::mem::take(&mut self.pending) {
            let target = self.symbols.iter().find(|symbol| symbol.name == reloc.symbol && symbol.section == section);
            let section = &mut self.sections[section];
            match target {
                Some(symbol) if reloc.kind.relative() => {
                    let (at, size) = (reloc.offset as usize, reloc.kind.size());
                    let value = symbol.offset.wrapping_add_signed(reloc.addend);
                    let word = reloc
                        .kind
                        .apply(read(&section.bytes, at, size, big_endian), reloc.offset, value)
                        .map_err(|error| SourceError { line, error })?;
                    write(&mut section.bytes, at, size, big_endian, word);
                }
                _ => section.relocs.push(reloc),
            }
        }
        for symbol in &mut self.symbols {
            symbol.global = self.globals.contains(&symbol.name);
        }
        Ok(Object { cpu: self.cpu, sections: self.sections, symbols: self.symbols })
    }
}

/// Assembles a source text: see the crate's documentation for its lines and directives. An
/// instruction's numeric target is an offset in its section, as a label is.
pub(crate) fn assemble_source(cpu: Cpu, source: &str) -> Result<Object, SourceError> {
    let mut unit = Unit { cpu, sections: Vec::new(), current: None, symbols: Vec::new(), globals: Vec::new(), pending: Vec::new() };
    for (at, line) in source.lines().enumerate() {
        unit.line(at + 1, line).map_err(|error| SourceError { line: at + 1, error })?;
    }
    unit.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sections of an ELF file: each one's name and the ten words of its header.
    fn sections(elf: &[u8], big: bool) -> Vec<(String, [u32; 10])> {
        let word = |at: usize| read(elf, at, 4, big);
        let half = |at: usize| read(elf, at, 2, big) as usize;
        let (start, count, names) = (word(32) as usize, half(48), half(50));
        let header = |n: usize| -> [u32; 10] { std::array::from_fn(|field| word(start + 40 * n + 4 * field)) };
        let titles = header(names)[4] as usize;
        (0..count)
            .map(|n| {
                let title = &elf[titles + header(n)[0] as usize..];
                (String::from_utf8_lossy(&title[..title.iter().position(|&b| b == 0).unwrap()]).into_owned(), header(n))
            })
            .collect()
    }

    fn section<'a>(all: &'a [(String, [u32; 10])], name: &str) -> &'a [u32; 10] {
        &all.iter().find(|(title, _)| title == name).unwrap_or_else(|| panic!("no section {name}")).1
    }

    /// The records of a section of relocations: offset, symbol, kind, addend.
    fn records(elf: &[u8], header: &[u32; 10], big: bool) -> Vec<(u32, u32, u32, i32)> {
        let word = |at: usize| read(elf, at, 4, big);
        (0..header[5] as usize / 12)
            .map(|n| {
                let at = header[4] as usize + 12 * n;
                (word(at), word(at + 4) >> 8, word(at + 4) & 0xff, word(at + 8).cast_signed())
            })
            .collect()
    }

    /// The symbols of a file: name, value, whether global, the section's index.
    fn symbols(elf: &[u8], all: &[(String, [u32; 10])], big: bool) -> Vec<(String, u32, bool, u32)> {
        let (table, strings) = (section(all, ".symtab"), section(all, ".strtab")[4] as usize);
        (0..table[5] as usize / 16)
            .map(|n| {
                let at = table[4] as usize + 16 * n;
                let title = &elf[strings + read(elf, at, 4, big) as usize..];
                let title = String::from_utf8_lossy(&title[..title.iter().position(|&b| b == 0).unwrap()]).into_owned();
                (title, read(elf, at + 4, 4, big), elf[at + 12] >> 4 == 1, read(elf, at + 14, 2, big))
            })
            .collect()
    }

    #[test]
    fn a_mips_object_is_an_elf_file_a_linker_reads() {
        let object = assemble_source(
            Cpu::N64,
            ".global main
            main:   jal   far
                    nop
                    bnez  $2, elsewhere
                    lui   $4, %hi(count+8)
            .section .text.more
            elsewhere: nop
            .data
            here:   .word 7, here+4
            .bss
            count:  .space 12",
        )
        .unwrap();
        let elf = object.to_elf().unwrap();
        assert_eq!(&elf[..8], b"\x7fELF\x01\x02\x01\x00", "32 bits, the high byte first");
        assert_eq!((read(&elf, 16, 2, true), read(&elf, 18, 2, true)), (1, 8), "relocatable, MIPS");
        let all = sections(&elf, true);
        let names: Vec<&str> = all.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["", ".text", ".text.more", ".data", ".bss", ".rela.text", ".rela.data", ".symtab", ".strtab", ".shstrtab"]);
        // Type, flags and size by the name: code, data that is written to, zeroed storage.
        let kind = |name: &str| (section(&all, name)[1], section(&all, name)[2], section(&all, name)[5]);
        assert_eq!((kind(".text"), kind(".text.more"), kind(".data"), kind(".bss")), ((1, 6, 16), (1, 6, 4), (1, 3, 8), (8, 3, 12)));
        let data = section(&all, ".data")[4] as usize;
        assert_eq!(elf[data..data + 8], [0, 0, 0, 7, 0, 0, 0, 0]);

        let names = symbols(&elf, &all, true);
        let index = |name: &str| names.iter().position(|(title, ..)| title == name).unwrap() as u32;
        assert_eq!(names[index("main") as usize], ("main".to_owned(), 0, true, 1));
        assert_eq!(names[index("count") as usize], ("count".to_owned(), 0, false, 4));
        assert_eq!(names[index("far") as usize], ("far".to_owned(), 0, true, 0), "a name no label defines");
        let table = section(&all, ".symtab");
        assert_eq!((table[6], table[7]), (8, index("main")), "the names' table, and the first name that is not local");
        assert!(index("elsewhere") < index("main") && index("main") < index("far"));

        // A jump, a branch counted from the place with the four bytes in what is added, a half.
        let text = section(&all, ".rela.text");
        assert_eq!((text[1], text[6], text[7]), (4, 7, 1), "with addends, of the symbols' table, for the code");
        assert_eq!(records(&elf, text, true), [(0, index("far"), 4, 0), (8, index("elsewhere"), 10, -4), (12, index("count"), 5, 8)]);
        assert_eq!(records(&elf, section(&all, ".rela.data"), true), [(4, index("here"), 2, 4)]);
    }

    #[test]
    fn a_superh_object_has_its_own_numbers_and_byte_order() {
        let object = assemble_source(
            Cpu::DREAMCAST,
            "start:  bsr   far
                    bt    far
                    mov.l pool,r1
                    mov.w pool+2,r2
            .section .rodata
            pool:   .long start",
        )
        .unwrap();
        let elf = object.to_elf().unwrap();
        assert_eq!((elf[5], read(&elf, 18, 2, false)), (1, 42), "the low byte first, SuperH");
        let all = sections(&elf, false);
        assert_eq!(section(&all, ".rodata")[2], 2, "read, and neither written nor run");
        let names = symbols(&elf, &all, false);
        let index = |name: &str| names.iter().position(|(title, ..)| title == name).unwrap() as u32;
        assert_eq!(
            records(&elf, section(&all, ".rela.text"), false),
            [(0, index("far"), 4, -4), (2, index("far"), 3, -4), (4, index("pool"), 5, -4), (6, index("pool"), 6, -2)]
        );
        assert_eq!(records(&elf, section(&all, ".rela.rodata"), false), [(0, index("start"), 1, 0)]);
    }

    /// A function of a 64-bit PowerPC program: its descriptor, an entry of the table of
    /// contents, and the code that reads the entry and calls.
    const DESCRIBED: &str = "
            .section .opd
            .align 3
            .global main
            main:   .quad .L.main, .TOC.@tocbase, 0
            .section .toc
            .LC0:   .quad counter+16
            .section .text.main
            .L.main:
                    addis 3, 2, .LC0@toc@ha
                    ld    3, .LC0@toc@l(3)
                    bl    other
                    nop
                    blr";

    #[test]
    fn a_64_bit_powerpc_object() {
        let object = assemble_source(Cpu::PPC64_ALTIVEC, DESCRIBED).unwrap();
        let elf = object.to_elf64().unwrap();
        assert_eq!(&elf[..8], b"\x7fELF\x02\x02\x01\x00", "64 bits, the high byte first");
        let long = |at: usize| u64::from_be_bytes(elf[at..at + 8].try_into().unwrap());
        assert_eq!((read(&elf, 16, 2, true), read(&elf, 18, 2, true), read(&elf, 48, 4, true)), (1, 21, 1), "relocatable, the first ABI");
        let (start, count, names) = (long(40) as usize, read(&elf, 60, 2, true) as usize, read(&elf, 62, 2, true) as usize);
        // A section's header: its name, its type, and the six doublewords and two words after.
        let header = |n: usize| start + 64 * n;
        let titles = long(header(names) + 24) as usize;
        let text = |from: usize| String::from_utf8_lossy(&elf[from..from + elf[from..].iter().position(|&b| b == 0).unwrap()]).into_owned();
        let all: Vec<String> = (0..count).map(|n| text(titles + read(&elf, header(n), 4, true) as usize)).collect();
        assert_eq!(all, ["", ".opd", ".toc", ".text.main", ".rela.opd", ".rela.toc", ".rela.text.main", ".symtab", ".strtab", ".shstrtab"]);
        let at = |name: &str| header(all.iter().position(|title| title == name).unwrap());
        let kind = |name: &str| (read(&elf, at(name) + 4, 4, true), long(at(name) + 8), long(at(name) + 32));
        assert_eq!((kind(".opd"), kind(".toc"), kind(".text.main")), ((1, 3, 24), (1, 3, 8), (1, 6, 20)));
        let strings = long(at(".strtab") + 24) as usize;
        let symbol = |n: u64| text(strings + read(&elf, long(at(".symtab") + 24) as usize + 24 * n as usize, 4, true) as usize);
        // Each record: where, the symbol and the kind, and what is added.
        let records = |name: &str| -> Vec<(u64, String, u64, u64)> {
            let (from, size) = (long(at(name) + 24) as usize, long(at(name) + 32) as usize);
            assert_eq!((read(&elf, at(name) + 4, 4, true), long(at(name) + 56)), (4, 24), "with addends");
            (0..size / 24)
                .map(|n| from + 24 * n)
                .map(|r| (long(r), symbol(long(r + 8) >> 32), long(r + 8) & 0xffff_ffff, long(r + 16)))
                .collect()
        };
        let named = |name: &str| name.to_owned();
        assert_eq!(records(".rela.opd"), [(0, named(".L.main"), 38, 0), (8, named(".TOC."), 51, 0)]);
        assert_eq!(records(".rela.toc"), [(0, named("counter"), 38, 16)]);
        // A half is the low two bytes of its instruction; a branch is the whole word.
        assert_eq!(records(".rela.text.main"), [(2, named(".LC0"), 50, 0), (6, named(".LC0"), 64, 0), (8, named("other"), 10, 0)]);
        assert!(assemble_source(Cpu::GAMECUBE, "blr").unwrap().to_elf64().is_err(), "a 32-bit processor has no such object");
    }

    #[test]
    fn a_64_bit_powerpc_program_reads_its_table_of_contents() {
        let source = format!(
            "{DESCRIBED}\n.section .opd\nother: .quad .L.other, .TOC.@tocbase, 0\n.section .text.other\n.L.other: blr\n.data\ncounter: .space 24"
        );
        let object = assemble_source(Cpu::PPC64_ALTIVEC, &source).unwrap();
        let image = object.image(0x1_0000).unwrap();
        let long = |at: usize| u64::from_be_bytes(image[at..at + 8].try_into().unwrap());
        // The descriptors, 48 bytes; the table, 8; the two functions, 20 and 4; the data.
        let (toc, main, other, counter) = (0x1_0030 + 0x8000, 0x1_0038, 0x1_004c, 0x1_0050);
        assert_eq!([long(0), long(8), long(16)], [main, toc, 0]);
        assert_eq!([long(24), long(32)], [other, toc]);
        assert_eq!(long(0x30), counter + 16);
        let word = |at: usize| read(&image, at, 4, true);
        assert_eq!(word(0x38), 0x3c62_0000, "the entry is 0x8000 below the base: no high part");
        assert_eq!(word(0x3c), 0xe863_8000);
        assert_eq!(word(0x40), 0x4800_000d, "a call of a descriptor goes to its code");
    }

    #[test]
    fn storage_with_a_value_in_it_is_not_zeroed_storage() {
        let object = assemble_source(Cpu::N64, ".bss\nflag: .word 1").unwrap();
        let elf = object.to_elf().unwrap();
        assert_eq!(section(&sections(&elf, true), ".bss")[1..3], [1, 3]);
    }
}
