//! An object of the 64-bit PowerPC as a relocatable 64-bit ELF file, the one a linker of that
//! machine's programs reads: the headers, symbols and relocation records are the wide ones, and
//! the relocation numbers are those of the processor's 64-bit ABI with descriptors and a table of
//! contents.

use crate::reloc::RelocKind;
use crate::source::{Object, Section, elf_kind, name};
use crate::{Cpu, Error};

const PROGBITS: u64 = 1;
const NOBITS: u64 = 8;
const WRITE: u64 = 1;
const ALLOC: u64 = 2;
/// Storage each thread has its own copy of.
const TLS: u64 = 0x400;

/// A section's type and flags by its name. Beside what every machine's names say, the function
/// descriptors (`.opd`) and the table of contents (`.toc`, `.got`) are data that is written to,
/// and `.tdata` and `.tbss` are each thread's own.
fn kind(section: &Section) -> (u64, u64) {
    let is = |names: &[&str]| {
        names.iter().any(|name| section.name.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')))
    };
    if is(&[".opd", ".toc", ".got"]) {
        (PROGBITS, ALLOC | WRITE)
    } else if is(&[".tdata"]) {
        (PROGBITS, ALLOC | WRITE | TLS)
    } else if is(&[".tbss"]) {
        let empty = section.relocs.is_empty() && section.bytes.iter().all(|&byte| byte == 0);
        (if empty { NOBITS } else { PROGBITS }, ALLOC | WRITE | TLS)
    } else {
        let (kind, flags) = elf_kind(section);
        (u64::from(kind), u64::from(flags))
    }
}

/// The number the 64-bit PowerPC's ELF files have for a relocation, and how far into the
/// instruction the bytes it fills are: a half of an address is the word's last two bytes, and the
/// record names those.
fn number(kind: RelocKind) -> Option<(u64, u64)> {
    Some(match kind {
        RelocKind::Abs32 => (1, 0),
        RelocKind::PpcAbs24 => (2, 0),
        RelocKind::PpcLo16 => (4, 2),
        RelocKind::PpcHi16 => (5, 2),
        RelocKind::PpcHa16 => (6, 2),
        RelocKind::PpcAbs14 => (7, 0),
        RelocKind::PpcRel24 => (10, 0),
        RelocKind::PpcRel14 => (11, 0),
        RelocKind::Abs64 => (38, 0),
        RelocKind::PpcToc16 => (47, 2),
        RelocKind::PpcTocLo16 => (48, 2),
        RelocKind::PpcTocHa16 => (50, 2),
        RelocKind::PpcTocBase => (51, 0),
        RelocKind::PpcLo16Ds => (57, 2),
        RelocKind::PpcToc16Ds => (63, 2),
        RelocKind::PpcTocLo16Ds => (64, 2),
        _ => return None,
    })
}

/// One section of the file: its name, then its header's type, flags, size, link, info, alignment
/// and record size, and its bytes.
struct Part {
    name: String,
    header: [u64; 7],
    bytes: Vec<u8>,
}

impl Object {
    /// The object as a relocatable 64-bit ELF file of the 64-bit PowerPC, big-endian: what a
    /// linker of that machine's programs reads. Sections, symbols and relocations are as
    /// [`Object::to_elf`] writes them, in the wide records of the format.
    ///
    /// The relocation numbers are the 64-bit ABI's: `R_PPC64_ADDR32`, `_ADDR24`, `_ADDR16_LO`,
    /// `_ADDR16_HI`, `_ADDR16_HA`, `_ADDR14`, `_REL24`, `_REL14`, `_ADDR64`, `_TOC16`,
    /// `_TOC16_LO`, `_TOC16_HA`, `_TOC`, `_ADDR16_LO_DS`, `_TOC16_DS` and `_TOC16_LO_DS`. A record
    /// for a half of an address names the two bytes that hold it, not the instruction's first.
    ///
    /// Refused when the object is of another machine.
    pub fn to_elf64(&self) -> Result<Vec<u8>, Error> {
        if !matches!(self.cpu, Cpu::Ppc(ppc) if ppc.doubleword) {
            return Err(Error::Operands("a 64-bit object of a machine that is not the 64-bit PowerPC".to_owned()));
        }
        let put16 = |out: &mut Vec<u8>, value: u16| out.extend_from_slice(&value.to_be_bytes());
        let put32 = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&value.to_be_bytes());
        let put64 = |out: &mut Vec<u8>, value: u64| out.extend_from_slice(&value.to_be_bytes());

        // The symbols: the empty one, the local labels, the global ones, the names left undefined.
        let mut strings = vec![0];
        let mut symbols = vec![0; 24];
        let mut index = vec![0u64; self.symbols.len()];
        let (mut count, mut locals) = (1, 1);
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
            None => count + undefined.iter().position(|&name| name == named).unwrap_or(0) as u64,
        };

        let mut all: Vec<Part> = Vec::new();
        for section in &self.sections {
            let (kind, flags) = kind(section);
            let bytes = if kind == NOBITS { Vec::new() } else { section.bytes.clone() };
            all.push(Part { name: section.name.clone(), header: [kind, flags, section.bytes.len() as u64, 0, 0, section.align, 0], bytes });
        }
        let with_relocs = self.sections.iter().filter(|section| !section.relocs.is_empty()).count();
        let symtab = (1 + self.sections.len() + with_relocs) as u64;
        for (at, section) in self.sections.iter().enumerate().filter(|(_, section)| !section.relocs.is_empty()) {
            let mut records = Vec::new();
            for reloc in &section.relocs {
                let (number, within) = number(reloc.kind)
                    .ok_or_else(|| Error::Operands(format!("a relocation of the kind {:?}, which is not of this machine", reloc.kind)))?;
                put64(&mut records, reloc.offset + within);
                put64(&mut records, (symbol_of(&reloc.symbol) << 32) | number);
                put64(&mut records, reloc.addend.cast_unsigned());
            }
            // With addends, and the flag that says the header names the section they are of.
            let header = [4, 0x40, records.len() as u64, symtab, at as u64 + 1, 8, 24];
            all.push(Part { name: format!(".rela{}", section.name), header, bytes: records });
        }
        all.push(Part { name: ".symtab".to_owned(), header: [2, 0, symbols.len() as u64, symtab + 1, locals, 8, 24], bytes: symbols });
        all.push(Part { name: ".strtab".to_owned(), header: [3, 0, strings.len() as u64, 0, 0, 1, 0], bytes: strings });
        let mut titles = vec![0];
        let mut title_of: Vec<u32> = all.iter().map(|part| name(&mut titles, &part.name)).collect();
        title_of.push(name(&mut titles, ".shstrtab"));
        all.push(Part { name: ".shstrtab".to_owned(), header: [3, 0, titles.len() as u64, 0, 0, 1, 0], bytes: titles });

        if all.len() + 1 >= 0xff00 {
            return Err(Error::Range(format!("{} sections are more than the file's header counts", all.len() + 1)));
        }

        let mut out = vec![0; 64];
        let mut offsets = Vec::with_capacity(all.len());
        for part in &all {
            out.resize(out.len().next_multiple_of(part.header[5].max(1) as usize), 0);
            offsets.push(out.len() as u64);
            out.extend_from_slice(&part.bytes);
        }
        out.resize(out.len().next_multiple_of(8), 0);
        let headers_at = out.len() as u64;
        out.extend_from_slice(&[0; 64]);
        for ((part, title), offset) in all.iter().zip(&title_of).zip(&offsets) {
            let [kind, flags, size, link, info, align, each] = part.header;
            put32(&mut out, *title);
            put32(&mut out, kind as u32);
            for wide in [flags, 0, *offset, size] {
                put64(&mut out, wide);
            }
            put32(&mut out, link as u32);
            put32(&mut out, info as u32);
            put64(&mut out, align);
            put64(&mut out, each);
        }
        let mut head = vec![0x7f, b'E', b'L', b'F', 2, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        put16(&mut head, 1);
        put16(&mut head, 21);
        put32(&mut head, 1);
        for wide in [0, 0, headers_at] {
            put64(&mut head, wide);
        }
        // The flags: the first version of the ABI, the one with descriptors.
        put32(&mut head, 1);
        for half in [64, 0, 0, 64, all.len() + 1, all.len()] {
            put16(&mut head, half as u16);
        }
        out[..64].copy_from_slice(&head);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Cpu, assemble_source};

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    fn wide(bytes: &[u8], at: usize) -> u64 {
        u64::from_be_bytes(bytes[at..at + 8].try_into().unwrap())
    }

    /// The sections of a 64-bit file: each one's name, type, flags, offset, size, link and info.
    fn sections(elf: &[u8]) -> Vec<(String, u32, u64, usize, usize, u32, u32)> {
        let half = |at: usize| usize::from(u16::from_be_bytes([elf[at], elf[at + 1]]));
        let (start, count, names) = (wide(elf, 0x28) as usize, half(0x3c), half(0x3e));
        let titles = wide(elf, start + 64 * names + 0x18) as usize;
        (0..count)
            .map(|n| {
                let at = start + 64 * n;
                let title = &elf[titles + word(elf, at) as usize..];
                let title = String::from_utf8_lossy(&title[..title.iter().position(|&b| b == 0).unwrap()]).into_owned();
                let (offset, size) = (wide(elf, at + 0x18) as usize, wide(elf, at + 0x20) as usize);
                (title, word(elf, at + 4), wide(elf, at + 8), offset, size, word(elf, at + 0x28), word(elf, at + 0x2c))
            })
            .collect()
    }

    #[test]
    fn a_function_with_its_descriptor_is_a_wide_object() {
        let object = assemble_source(
            Cpu::PS3,
            ".section .opd
            .global main
            main:   .quad .main, .TOC.@tocbase, 0
            .text
            .main:  ld    4, .text_at@toc(2)
                    addis 5, 2, count@toc@ha
                    addi  5, 5, count@toc@l
                    bl    other
                    nop
                    lis   6, far@ha
                    ld    6, far@l(6)
                    blr
            .section .toc
            .text_at: .tc text[TC], text
            .rodata
            text:   .asciz \"a line\"
            .section .tbss
            count:  .space 8",
        )
        .unwrap();
        let elf = object.to_elf64().unwrap();
        assert_eq!(&elf[..8], b"\x7fELF\x02\x02\x01\x00", "64 bits, the high byte first");
        assert_eq!(elf[16..20], [0, 1, 0, 21], "relocatable, the 64-bit PowerPC");
        let all = sections(&elf);
        let of = |name: &str| all.iter().find(|section| section.0 == name).unwrap_or_else(|| panic!("no section {name}"));
        assert_eq!((of(".opd").1, of(".opd").2, of(".opd").4), (1, 3, 24), "descriptors are data");
        assert_eq!((of(".text").2, of(".toc").2, of(".rodata").2), (6, 3, 2));
        assert_eq!((of(".tbss").1, of(".tbss").2, of(".tbss").4), (8, 0x403, 8), "a thread's own zeroed storage");

        // The symbols: a name, the section and the offset.
        let (table, strings) = (of(".symtab"), of(".strtab").3);
        let symbols: Vec<(String, u16, u64, u8)> = (0..table.4 / 24)
            .map(|n| {
                let at = table.3 + 24 * n;
                let title = &elf[strings + word(&elf, at) as usize..];
                let title = String::from_utf8_lossy(&title[..title.iter().position(|&b| b == 0).unwrap()]).into_owned();
                (title, u16::from_be_bytes([elf[at + 6], elf[at + 7]]), wide(&elf, at + 8), elf[at + 4] >> 4)
            })
            .collect();
        let index = |name: &str| symbols.iter().position(|symbol| symbol.0 == name).unwrap() as u64;
        assert_eq!(symbols[index("main") as usize], ("main".to_owned(), 1, 0, 1));
        assert_eq!(symbols[index(".main") as usize], (".main".to_owned(), 2, 0, 0));
        assert_eq!(symbols[index("other") as usize], ("other".to_owned(), 0, 0, 1), "a name no label defines");
        assert_eq!(u64::from(table.6), index("main"), "the first name that is not local");

        // The records: the place, the symbol, the number, what is added.
        let records = |name: &str| -> Vec<(u64, u64, u64, i64)> {
            let section = of(name);
            (0..section.4 / 24)
                .map(|n| {
                    let at = section.3 + 24 * n;
                    let info = wide(&elf, at + 8);
                    (wide(&elf, at), info >> 32, info & 0xffff_ffff, wide(&elf, at + 16).cast_signed())
                })
                .collect()
        };
        assert_eq!(records(".rela.opd"), [(0, index(".main"), 38, 0), (8, index(".TOC."), 51, 0)]);
        assert_eq!(
            records(".rela.text"),
            [
                (2, index(".text_at"), 63, 0),
                (6, index("count"), 50, 0),
                (10, index("count"), 48, 0),
                (12, index("other"), 10, 0),
                (22, index("far"), 6, 0),
                (26, index("far"), 57, 0),
            ]
        );
        assert_eq!(records(".rela.toc"), [(0, index("text"), 38, 0)]);
        assert_eq!(of(".rela.text").6, 2, "of the code");
    }

    #[test]
    fn another_machine_s_object_is_refused() {
        let object = assemble_source(Cpu::GAMECUBE, "blr").unwrap();
        assert!(object.to_elf64().is_err());
    }
}
