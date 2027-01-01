//! A small writer of relocatable objects and archives for the tests, so they need no compiler.

use crate::object::{
    Machine, Order, SHF_ALLOC, SHF_EXECINSTR, SHF_WRITE, SHT_NOBITS, SHT_PROGBITS, SHT_REL, SHT_RELA, SHT_STRTAB, SHT_SYMTAB,
};

struct Part {
    name: String,
    kind: u32,
    flags: u32,
    align: u32,
    size: u32,
    bytes: Vec<u8>,
    /// Offset, kind, symbol, addend.
    relocs: Vec<(u32, u8, usize, i32)>,
}

struct Name {
    text: String,
    value: u32,
    size: u32,
    bind: u8,
    kind: u8,
    place: u16,
}

/// An object in the making. A section is known by its index in the file, a symbol by the number
/// the method that made it returned.
pub(crate) struct Build {
    machine: Machine,
    big: bool,
    /// The relocations carry what they add.
    rela: bool,
    parts: Vec<Part>,
    names: Vec<Name>,
}

impl Build {
    pub(crate) fn new(machine: Machine, big: bool, rela: bool) -> Self {
        Self { machine, big, rela, parts: Vec::new(), names: Vec::new() }
    }

    /// A section of any kind; the others below are made with it.
    pub(crate) fn raw(&mut self, name: &str, kind: u32, flags: u32, align: u32, bytes: &[u8]) -> usize {
        self.parts.push(Part {
            name: name.to_owned(),
            kind,
            flags,
            align,
            size: bytes.len() as u32,
            bytes: bytes.to_vec(),
            relocs: Vec::new(),
        });
        self.parts.len()
    }

    fn words(&self, words: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for &word in words {
            Order(self.big).put32(&mut bytes, word);
        }
        bytes
    }

    /// A section of code, of these words.
    pub(crate) fn code(&mut self, name: &str, words: &[u32]) -> usize {
        let bytes = self.words(words);
        self.raw(name, SHT_PROGBITS, SHF_ALLOC | SHF_EXECINSTR, 4, &bytes)
    }

    /// A section of data that is written to, of these words.
    pub(crate) fn data(&mut self, name: &str, words: &[u32]) -> usize {
        let bytes = self.words(words);
        self.raw(name, SHT_PROGBITS, SHF_ALLOC | SHF_WRITE, 4, &bytes)
    }

    /// A section of zeroed storage.
    pub(crate) fn zeroed(&mut self, name: &str, size: u32, align: u32) -> usize {
        let part = self.raw(name, SHT_NOBITS, SHF_ALLOC | SHF_WRITE, align, &[]);
        self.parts[part - 1].size = size;
        part
    }

    fn name(&mut self, name: &str, value: u32, size: u32, bind: u8, kind: u8, place: u16) -> usize {
        self.names.push(Name { text: name.to_owned(), value, size, bind, kind, place });
        self.names.len() - 1
    }

    pub(crate) fn global(&mut self, name: &str, section: usize, value: u32) -> usize {
        self.name(name, value, 0, 1, 0, section as u16)
    }

    pub(crate) fn weak(&mut self, name: &str, section: usize, value: u32) -> usize {
        self.name(name, value, 0, 2, 0, section as u16)
    }

    pub(crate) fn local(&mut self, name: &str, section: usize, value: u32) -> usize {
        self.name(name, value, 0, 0, 0, section as u16)
    }

    /// The symbol that stands for a section itself.
    pub(crate) fn section_symbol(&mut self, section: usize) -> usize {
        self.name("", 0, 0, 0, 3, section as u16)
    }

    pub(crate) fn undefined(&mut self, name: &str) -> usize {
        self.name(name, 0, 0, 1, 0, 0)
    }

    pub(crate) fn weak_undefined(&mut self, name: &str) -> usize {
        self.name(name, 0, 0, 2, 0, 0)
    }

    pub(crate) fn absolute(&mut self, name: &str, value: u32) -> usize {
        self.name(name, value, 0, 1, 0, 0xfff1)
    }

    pub(crate) fn common(&mut self, name: &str, size: u32, align: u32) -> usize {
        self.name(name, align, size, 1, 1, 0xfff2)
    }

    /// A relocation of a section. In an object of the form that keeps what is added in the
    /// patched bytes, `addend` is not written; the test puts it into the section's words.
    pub(crate) fn reloc(&mut self, section: usize, at: u32, kind: u8, symbol: usize, addend: i32) {
        self.parts[section - 1].relocs.push((at, kind, symbol, addend));
    }

    /// The object's file.
    pub(crate) fn finish(&self) -> Vec<u8> {
        let order = Order(self.big);
        // The local names come first in a symbol table; `moved` is where each name went.
        let mut sorted: Vec<usize> = (0..self.names.len()).collect();
        sorted.sort_by_key(|&n| self.names[n].bind != 0);
        let locals = 1 + self.names.iter().filter(|n| n.bind == 0).count();
        let mut moved = vec![0; self.names.len()];
        let mut strings = vec![0];
        let mut symbols = vec![0; 16];
        for (to, &n) in sorted.iter().enumerate() {
            moved[n] = to + 1;
            let name = &self.names[n];
            order.put32(&mut symbols, if name.text.is_empty() { 0 } else { strings.len() as u32 });
            if !name.text.is_empty() {
                strings.extend_from_slice(name.text.as_bytes());
                strings.push(0);
            }
            order.put32(&mut symbols, name.value);
            order.put32(&mut symbols, name.size);
            symbols.extend_from_slice(&[name.bind << 4 | name.kind, 0]);
            order.put16(&mut symbols, name.place);
        }

        // Every section as its header's fields and its bytes: the given ones, their relocations,
        // then the tables.
        let mut all: Vec<(String, [u32; 7], Vec<u8>)> = Vec::new();
        for part in &self.parts {
            all.push((part.name.clone(), [part.kind, part.flags, part.size, 0, 0, part.align, 0], part.bytes.clone()));
        }
        let symtab = self.parts.len() + self.parts.iter().filter(|p| !p.relocs.is_empty()).count() + 1;
        for (n, part) in self.parts.iter().enumerate().filter(|(_, p)| !p.relocs.is_empty()) {
            let mut records = Vec::new();
            for &(at, kind, symbol, addend) in &part.relocs {
                order.put32(&mut records, at);
                order.put32(&mut records, (moved[symbol] as u32) << 8 | u32::from(kind));
                if self.rela {
                    order.put32(&mut records, addend as u32);
                }
            }
            let (prefix, kind, each) = if self.rela { (".rela", SHT_RELA, 12) } else { (".rel", SHT_REL, 8) };
            all.push((format!("{prefix}{}", part.name), [kind, 0, records.len() as u32, symtab as u32, n as u32 + 1, 4, each], records));
        }
        all.push((".symtab".to_owned(), [SHT_SYMTAB, 0, symbols.len() as u32, symtab as u32 + 1, locals as u32, 4, 16], symbols));
        all.push((".strtab".to_owned(), [SHT_STRTAB, 0, strings.len() as u32, 0, 0, 1, 0], strings));
        let mut titles = vec![0];
        let mut title_at = Vec::new();
        for (name, ..) in &all {
            title_at.push(titles.len() as u32);
            titles.extend_from_slice(name.as_bytes());
            titles.push(0);
        }
        title_at.push(titles.len() as u32);
        titles.extend_from_slice(b".shstrtab\0");
        all.push((".shstrtab".to_owned(), [SHT_STRTAB, 0, titles.len() as u32, 0, 0, 1, 0], titles));

        let mut out = vec![0; 52];
        let mut headers = vec![[0u32; 10]];
        for ((_, [kind, flags, size, link, info, align, each], bytes), title) in all.iter().zip(title_at) {
            while !out.len().is_multiple_of((*align as usize).max(1)) {
                out.push(0);
            }
            headers.push([title, *kind, *flags, 0, out.len() as u32, *size, *link, *info, *align, *each]);
            out.extend_from_slice(bytes);
        }
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        let headers_at = out.len() as u32;
        for header in &headers {
            for &field in header {
                order.put32(&mut out, field);
            }
        }
        let mut head = b"\x7fELF".to_vec();
        head.extend_from_slice(&[1, if self.big { 2 } else { 1 }, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        order.put16(&mut head, 1);
        order.put16(&mut head, self.machine.code());
        for word in [1, 0, 0, headers_at, 0] {
            order.put32(&mut head, word);
        }
        for half in [52, 0, 0, 40, headers.len(), headers.len() - 1] {
            order.put16(&mut head, half as u16);
        }
        out[..52].copy_from_slice(&head);
        out
    }
}

/// An archive of these members, with the two tables a real archiver writes: an index, which is
/// left empty here, and the long names.
pub(crate) fn archive(members: &[(&str, &[u8])]) -> Vec<u8> {
    fn member(out: &mut Vec<u8>, name: &str, body: &[u8]) {
        out.extend_from_slice(format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, 644, body.len()).as_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    let mut long = Vec::new();
    let mut titles = Vec::new();
    for (name, _) in members {
        if name.len() > 15 {
            titles.push(format!("/{}", long.len()));
            long.extend_from_slice(format!("{name}/\n").as_bytes());
        } else {
            titles.push(format!("{name}/"));
        }
    }
    let mut out = b"!<arch>\n".to_vec();
    member(&mut out, "/", &[0, 0, 0, 0]);
    if !long.is_empty() {
        member(&mut out, "//", &long);
    }
    for ((_, body), title) in members.iter().zip(&titles) {
        member(&mut out, title, body);
    }
    out
}
