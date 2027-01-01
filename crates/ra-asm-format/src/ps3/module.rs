//! A program or a module of the `PlayStation 3`'s main processor, as its plain ELF file has it:
//! 64-bit, big-endian, with addresses of 32 bits in its tables. A program is linked where it runs
//! and names its tables of libraries in a segment of parameters; a module is linked at zero, names
//! them in the information its first segment's physical address points at, and has a segment of
//! relocations that move it to where it is loaded.
//!
//! A library is a name and numbered entries. A module exports functions by a descriptor each (the
//! code's address and the table of contents its code expects in `r2`), and imports them through a
//! place per function that the loader fills with the address of the exporter's descriptor.

use anyhow::{Result, bail, ensure};

use crate::{ByteOrder, Reader};

/// The ELF type of a module, which is relocated; a program's is the usual executable's.
pub const MODULE: u16 = 0xffa4;
const PROGRAM: u16 = 2;
/// The machine: the 64-bit PowerPC.
const MACHINE: u16 = 21;
/// The kinds of segment: loaded, the parameters of a program's libraries, a module's relocations.
pub const LOAD: u32 = 1;
const LIBRARIES: u32 = 0x6000_0002;
const RELOCATIONS: u32 = 0x7000_00a4;
/// What the parameters of a program's libraries start with, after their size.
const LIBRARIES_MAGIC: u32 = 0x1b43_4cec;
/// The size of one relocation.
const RELOCATION: usize = 0x18;

/// A segment of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub kind: u32,
    /// Readable 4, writable 2, executable 1.
    pub flags: u32,
    /// Where it is linked.
    pub address: u64,
    /// Where its bytes are in the file, and how many.
    pub offset: usize,
    pub file_size: usize,
    /// Its size in memory, the rest of which is zeros.
    pub size: u64,
}

/// A library a module exports or imports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    /// `None` of the module's own entries: its start, its stop.
    pub name: Option<String>,
    pub attributes: u16,
    /// Each function's number, with the address of its descriptor (exported) or of the place the
    /// loader fills with one (imported).
    pub functions: Vec<(u32, u32)>,
    /// Each variable's number, with its address (exported) or the address of the table of places
    /// that refer to it (imported).
    pub variables: Vec<(u32, u32)>,
}

/// One relocation of a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relocation {
    /// The segment the place is in, and the place's offset in it.
    pub segment: u8,
    pub offset: u64,
    /// The kind, a PowerPC `R_PPC64_*` number.
    pub kind: u32,
    /// The segment the value is relative to, `None` of an absolute one.
    pub base: Option<u8>,
    pub addend: u64,
}

/// A program or a module, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    /// A module, which is relocated, and not a program.
    pub relocatable: bool,
    /// The address of the descriptor of where a program starts; zero in a module.
    pub entry: u64,
    pub segments: Vec<Segment>,
    /// A module's name.
    pub name: Option<String>,
    /// A module's table of contents, what its code expects in `r2`.
    pub toc: u32,
    pub exports: Vec<Library>,
    pub imports: Vec<Library>,
    pub relocations: Vec<Relocation>,
    /// Where a module's information is within its first segment.
    information: Option<u64>,
}

/// The loaded segments of a module as memory, each at an address.
pub struct Memory {
    parts: Vec<(u64, Vec<u8>)>,
}

impl Memory {
    /// The bytes at an address, to the end of the segment that holds it.
    pub fn at(&self, address: u64) -> Option<&[u8]> {
        self.parts
            .iter()
            .find_map(|(start, bytes)| bytes.get(usize::try_from(address.checked_sub(*start)?).ok()?..).filter(|rest| !rest.is_empty()))
    }

    fn at_mut(&mut self, address: u64) -> Option<&mut [u8]> {
        self.parts
            .iter_mut()
            .find_map(|(start, bytes)| bytes.get_mut(usize::try_from(address.checked_sub(*start)?).ok()?..).filter(|rest| !rest.is_empty()))
    }

    fn word(&self, address: u64) -> Result<u32> {
        let bytes = self.at(address).and_then(|bytes| bytes.get(..4));
        Ok(u32::from_be_bytes(bytes.ok_or_else(|| anyhow::anyhow!("nothing is loaded at {address:#x}"))?.try_into()?))
    }

    fn half(&self, address: u64) -> Result<u16> {
        Ok((self.word(address)? >> 16) as u16)
    }

    fn text(&self, address: u64) -> Option<String> {
        let bytes = self.at(address)?;
        let end = bytes.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&bytes[..end]).ok().map(str::to_owned)
    }

    /// The segments' addresses and bytes.
    pub fn parts(&self) -> &[(u64, Vec<u8>)] {
        &self.parts
    }
}

impl Module {
    /// Reads the file's headers, and its libraries as they are once it is loaded where it is
    /// linked.
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let r = Reader::new(bytes).with_order(ByteOrder::Big);
        ensure!(bytes.starts_with(b"\x7fELF\x02\x02"), "not a 64-bit big-endian ELF file");
        let (kind, machine) = (r.u16(16, "e_type")?, r.u16(18, "e_machine")?);
        ensure!(machine == MACHINE, "an ELF file of machine {machine}, not the 64-bit PowerPC");
        ensure!(matches!(kind, PROGRAM | MODULE), "an ELF file of type {kind:#x}, neither a program nor a module");
        let (table, row, count) =
            (usize::try_from(r.u64(0x20, "e_phoff")?)?, usize::from(r.u16(0x36, "e_phentsize")?), r.u16(0x38, "e_phnum")?);
        ensure!(row >= 0x38, "segments' headers of {row} bytes");
        let mut segments = Vec::new();
        let mut information = None;
        for n in 0..usize::from(count) {
            let at = table + n * row;
            let segment = Segment {
                kind: r.u32(at, "p_type")?,
                flags: r.u32(at + 4, "p_flags")?,
                offset: usize::try_from(r.u64(at + 8, "p_offset")?)?,
                address: r.u64(at + 0x10, "p_vaddr")?,
                file_size: usize::try_from(r.u64(at + 0x20, "p_filesz")?)?,
                size: r.u64(at + 0x28, "p_memsz")?,
            };
            r.slice(segment.offset, segment.file_size, "a segment")?;
            // A module's information is where its first segment's physical address says, which
            // is an offset of the file.
            if n == 0 {
                information = r.u64(at + 0x18, "p_paddr")?.checked_sub(segment.offset as u64);
            }
            segments.push(segment);
        }
        let mut module = Self {
            relocatable: kind == MODULE,
            entry: r.u64(0x18, "e_entry")?,
            segments,
            name: None,
            toc: 0,
            exports: vec![],
            imports: vec![],
            relocations: vec![],
            information: None,
        };
        for segment in module.segments.iter().filter(|segment| segment.kind == RELOCATIONS) {
            for at in (segment.offset..segment.offset + segment.file_size).step_by(RELOCATION) {
                let base = r.u8(at + 10, "a relocation's base")?;
                module.relocations.push(Relocation {
                    offset: r.u64(at, "a relocation's place")?,
                    base: (base != 0xff).then_some(base),
                    segment: r.u8(at + 11, "a relocation's segment")?,
                    kind: r.u32(at + 12, "a relocation's kind")?,
                    addend: r.u64(at + 16, "a relocation's value")?,
                });
            }
        }
        module.information = information;
        let linked: Vec<u64> = module.segments.iter().map(|segment| segment.address).collect();
        let memory = module.load(bytes, &linked)?;
        module.link(&memory, &linked)?;
        Ok(module)
    }

    /// The module as it is with each segment at the address `to` gives it: its loaded segments,
    /// and itself with its table of contents and its libraries' addresses where they are then.
    /// Two segments of a module may be linked over each other, and only moved is each its own.
    pub fn placed(&self, bytes: &[u8], to: &[u64]) -> Result<(Memory, Self)> {
        let memory = self.load(bytes, to)?;
        let mut moved = self.clone();
        moved.link(&memory, to)?;
        Ok((memory, moved))
    }

    /// Reads the name, the table of contents and the libraries from the loaded segments.
    fn link(&mut self, memory: &Memory, to: &[u64]) -> Result<()> {
        let module = self;
        let (exports, imports) = if module.relocatable {
            let within = module.information.ok_or_else(|| anyhow::anyhow!("a module with no information"))?;
            let at = to.first().copied().unwrap_or(0) + within;
            let name = memory.at(at + 4).and_then(|bytes| bytes.get(..28)).unwrap_or_default();
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            module.name = std::str::from_utf8(&name[..end]).ok().map(str::to_owned);
            module.toc = memory.word(at + 0x20)?;
            ((memory.word(at + 0x24)?, memory.word(at + 0x28)?), (memory.word(at + 0x2c)?, memory.word(at + 0x30)?))
        } else if let Some(at) =
            module.segments.iter().find(|segment| segment.kind == LIBRARIES && segment.file_size >= 0x20).map(|s| s.address)
        {
            ensure!(
                memory.word(at + 4)? == LIBRARIES_MAGIC,
                "a program whose libraries' parameters start with {:#x}",
                memory.word(at + 4)?
            );
            ((memory.word(at + 0x10)?, memory.word(at + 0x14)?), (memory.word(at + 0x18)?, memory.word(at + 0x1c)?))
        } else {
            ((0, 0), (0, 0))
        };
        module.exports = libraries(memory, exports, false)?;
        module.imports = libraries(memory, imports, true)?;
        Ok(())
    }

    /// The loaded segments with the module moved: each segment at the address `to` gives it, in
    /// the segments' order, and every relocation applied. A program is loaded where it is linked.
    pub fn load(&self, bytes: &[u8], to: &[u64]) -> Result<Memory> {
        ensure!(to.len() == self.segments.len(), "{} addresses for {} segments", to.len(), self.segments.len());
        let mut memory = Memory { parts: vec![] };
        for (segment, address) in self.segments.iter().zip(to).filter(|(segment, _)| segment.kind == LOAD) {
            let mut part = bytes[segment.offset..segment.offset + segment.file_size].to_vec();
            part.resize(usize::try_from(segment.size.max(segment.file_size as u64))?, 0);
            memory.parts.push((*address, part));
        }
        let of = |segment: u8| to.get(usize::from(segment)).copied().ok_or_else(|| anyhow::anyhow!("a relocation of segment {segment}"));
        for r in &self.relocations {
            let place = of(r.segment)? + r.offset;
            let value = r.base.map_or(Ok(0), of)?.wrapping_add(r.addend);
            let Some(bytes) = memory.at_mut(place) else {
                bail!("a relocation at {place:#x}, where nothing is loaded");
            };
            let mut put = |size: usize, mask: u64, value: u64| -> Result<()> {
                let field = bytes.get_mut(..size).ok_or_else(|| anyhow::anyhow!("a relocation at {place:#x}, at a segment's end"))?;
                let mut wide = [0u8; 8];
                wide[8 - size..].copy_from_slice(field);
                let new = u64::from_be_bytes(wide) & !mask | value & mask;
                field.copy_from_slice(&new.to_be_bytes()[8 - size..]);
                Ok(())
            };
            match r.kind {
                1 => put(4, 0xffff_ffff, value)?,
                4 => put(2, 0xffff, value)?,
                5 => put(2, 0xffff, value >> 16)?,
                6 => put(2, 0xffff, value.wrapping_add(0x8000) >> 16)?,
                10 => put(4, 0x03ff_fffc, value.wrapping_sub(place))?,
                11 => put(4, 0xfffc, value.wrapping_sub(place))?,
                38 => put(8, u64::MAX, value)?,
                44 => put(8, u64::MAX, value.wrapping_sub(place))?,
                57 => put(2, 0xfffc, value)?,
                other => bail!("a relocation of kind {other} at {place:#x}"),
            }
        }
        Ok(memory)
    }
}

/// A function of a loaded program or module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    /// Where its code starts, and how many bytes there are to the next function or the end of
    /// the code.
    pub address: u32,
    pub size: u32,
    /// Where its descriptor is, if it has one: what others call it through.
    pub descriptor: Option<u32>,
    /// The library that exports it, and its number there.
    pub export: Option<(Option<String>, u32)>,
}

impl Module {
    /// The table of contents the code of a loaded program or module expects: a module says its
    /// own, a program's is in the descriptor of where it starts.
    pub fn contents(&self, memory: &Memory) -> Option<u32> {
        if self.toc != 0 {
            return Some(self.toc);
        }
        let first = self.exports.iter().flat_map(|library| &library.functions).map(|&(_, descriptor)| u64::from(descriptor)).next();
        [Some(self.entry).filter(|&entry| entry != 0), first].into_iter().flatten().find_map(|descriptor| memory.word(descriptor + 4).ok())
    }

    /// The functions of a module placed at `to`, in the order of their addresses: those it
    /// exports, those that have a descriptor anywhere in what is loaded, and those its code
    /// calls. `self` is the module as it is once placed.
    pub fn functions(&self, memory: &Memory, to: &[u64]) -> Vec<Function> {
        let code: Vec<(u64, u64)> = self
            .segments
            .iter()
            .zip(to)
            .filter(|(segment, _)| segment.kind == LOAD && segment.flags & 1 != 0)
            .map(|(segment, &at)| (at, at + segment.file_size as u64))
            .collect();
        let within = |address: u64| address % 4 == 0 && code.iter().any(|&(start, end)| (start..end).contains(&address));
        let mut found: std::collections::BTreeMap<u32, Function> = std::collections::BTreeMap::new();
        let mut add = |address: u64, descriptor: Option<u32>, export: Option<(Option<String>, u32)>| {
            if !within(address) {
                return;
            }
            let function =
                found.entry(address as u32).or_insert(Function { address: address as u32, size: 0, descriptor: None, export: None });
            function.descriptor = function.descriptor.or(descriptor);
            function.export = function.export.take().or(export);
        };
        for library in &self.exports {
            for &(number, descriptor) in &library.functions {
                if let Ok(address) = memory.word(u64::from(descriptor)) {
                    add(u64::from(address), Some(descriptor), Some((library.name.clone(), number)));
                }
            }
        }
        if let Some(address) = Some(self.entry).filter(|&entry| entry != 0).and_then(|entry| memory.word(entry).ok()) {
            add(u64::from(address), Some(self.entry as u32), None);
        }
        // A descriptor is the code's address, then the table of contents: every pair of words
        // that is one is taken for one.
        if let Some(contents) = self.contents(memory) {
            for (start, bytes) in memory.parts() {
                let words = bytes.as_chunks::<4>().0;
                for (n, pair) in words.windows(2).enumerate() {
                    if u32::from_be_bytes(pair[1]) == contents {
                        add(u64::from(u32::from_be_bytes(pair[0])), Some((start + 4 * n as u64) as u32), None);
                    }
                }
            }
        }
        // A call that comes back goes to where a function starts.
        for &(start, end) in &code {
            let Some(bytes) = memory.at(start) else { continue };
            for (n, word) in bytes.as_chunks::<4>().0.iter().take(((end - start) / 4) as usize).enumerate() {
                let word = u32::from_be_bytes(*word);
                if word & 0xfc00_0003 == 0x4800_0001 {
                    let offset = i64::from((word & 0x03ff_fffc) as i32) << 38 >> 38;
                    add((start + 4 * n as u64).wrapping_add_signed(offset), None, None);
                }
            }
        }
        let mut all: Vec<Function> = found.into_values().collect();
        for n in 0..all.len() {
            let address = u64::from(all[n].address);
            let end = code.iter().find(|&&(start, end)| (start..end).contains(&address)).map_or(address, |&(_, end)| end);
            let next = all.get(n + 1).map_or(end, |next| u64::from(next.address).min(end));
            all[n].size = (next - address) as u32;
        }
        all
    }
}

/// The libraries of a table between two addresses: each entry starts with its own size.
fn libraries(memory: &Memory, (start, end): (u32, u32), imported: bool) -> Result<Vec<Library>> {
    let mut all = Vec::new();
    let mut at = u64::from(start);
    while at < u64::from(end) {
        let size = u64::from(memory.word(at)? >> 24);
        ensure!(size >= 0x1c, "a library's entry of {size} bytes at {at:#x}");
        let (functions, variables) = (u64::from(memory.half(at + 6)?), u64::from(memory.half(at + 8)?));
        let name = memory.word(at + 0x10)?;
        let (numbers, places) = (u64::from(memory.word(at + 0x14)?), u64::from(memory.word(at + 0x18)?));
        let pairs = |numbers: u64, places: u64, from: u64, count: u64, held: bool| -> Result<Vec<(u32, u32)>> {
            // An imported function's entry is the place itself, which the loader fills; an exported
            // one, and an imported variable's, is what the place holds.
            (from..from + count)
                .map(|n| Ok((memory.word(numbers + n * 4)?, if held { memory.word(places + n * 4)? } else { (places + n * 4) as u32 })))
                .collect()
        };
        let mut library = Library {
            name: (name != 0).then(|| memory.text(u64::from(name))).flatten(),
            attributes: memory.half(at + 4)?,
            functions: pairs(numbers, places, 0, functions, !imported)?,
            variables: vec![],
        };
        library.variables = if imported && size >= 0x24 {
            pairs(u64::from(memory.word(at + 0x1c)?), u64::from(memory.word(at + 0x20)?), 0, variables, true)?
        } else if imported {
            vec![]
        } else {
            pairs(numbers, places, functions, variables, true)?
        };
        all.push(library);
        at += size;
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(file: &mut [u8], at: usize, value: u64, size: usize) {
        file[at..at + size].copy_from_slice(&value.to_be_bytes()[8 - size..]);
    }

    /// A module of one loaded segment at zero and a segment of relocations: its information, one
    /// exported library of a function, one imported library of a function, all by addresses that
    /// the relocations give.
    fn module() -> Vec<u8> {
        let (segment_at, size) = (0x100usize, 0x100usize);
        let relocations_at = segment_at + size;
        // Within the segment: the information at 0, exports at 0x40, imports at 0x60, names and
        // tables from 0xa0.
        let pointers: [(usize, u64); 8] = [
            (0x24, 0x40),
            (0x28, 0x5c),
            (0x2c, 0x60),
            (0x30, 0x8c),
            (0x40 + 0x14, 0xb0),
            (0x40 + 0x18, 0xb4),
            (0x60 + 0x14, 0xb8),
            (0x60 + 0x18, 0xbc),
        ];
        let mut file = vec![0u8; relocations_at + (pointers.len() + 2) * RELOCATION];
        file[..6].copy_from_slice(b"\x7fELF\x02\x02");
        put(&mut file, 16, u64::from(MODULE), 2);
        put(&mut file, 18, u64::from(MACHINE), 2);
        put(&mut file, 0x20, 0x40, 8);
        put(&mut file, 0x36, 0x38, 2);
        put(&mut file, 0x38, 2, 2);
        for (n, (kind, offset, file_size, physical)) in
            [(LOAD, segment_at, size, segment_at), (RELOCATIONS, relocations_at, (pointers.len() + 2) * RELOCATION, 0)]
                .into_iter()
                .enumerate()
        {
            let at = 0x40 + n * 0x38;
            put(&mut file, at, u64::from(kind), 4);
            put(&mut file, at + 4, 5, 4);
            put(&mut file, at + 8, offset as u64, 8);
            put(&mut file, at + 0x18, physical as u64, 8);
            put(&mut file, at + 0x20, file_size as u64, 8);
            put(&mut file, at + 0x28, file_size as u64 + 0x40, 8);
        }
        let s = segment_at;
        file[s + 4..s + 10].copy_from_slice(b"a_name");
        put(&mut file, s + 0x20, 0x8000, 4);
        file[s + 0x40] = 0x1c;
        put(&mut file, s + 0x46, 1, 2);
        file[s + 0x60] = 0x2c;
        put(&mut file, s + 0x66, 1, 2);
        file[s + 0xa0..s + 0xa8].copy_from_slice(b"another\0");
        put(&mut file, s + 0xb0, 0x1111_2222, 4);
        put(&mut file, s + 0xb8, 0x3333_4444, 4);
        let mut rows: Vec<(usize, u32, u64)> = pointers.iter().map(|&(at, value)| (at, 1, value)).collect();
        // The imported library's name, the exported function's descriptor, and a branch.
        rows[5] = (0x40 + 0x18, 1, 0xb4);
        rows.push((0x60 + 0x10, 1, 0xa0));
        rows.push((0xc0, 10, 0x80));
        put(&mut file, s + 0xb4, 0xdead_beef, 4);
        put(&mut file, s + 0xc0, 0x4800_0001, 4);
        for (n, (at, kind, value)) in rows.into_iter().enumerate() {
            let row = relocations_at + n * RELOCATION;
            put(&mut file, row, at as u64, 8);
            file[row + 10] = 0;
            put(&mut file, row + 12, u64::from(kind), 4);
            put(&mut file, row + 16, value, 8);
        }
        file
    }

    #[test]
    fn a_module_gives_its_name_its_libraries_and_moves() {
        let file = module();
        let read = Module::read(&file).unwrap();
        assert!(read.relocatable);
        assert_eq!((read.name.as_deref(), read.toc, read.relocations.len()), (Some("a_name"), 0x8000, 10));
        assert_eq!(read.exports, [Library { name: None, attributes: 0, functions: vec![(0x1111_2222, 0xdead_beef)], variables: vec![] }]);
        assert_eq!(
            read.imports,
            [Library { name: Some("another".to_owned()), attributes: 0, functions: vec![(0x3333_4444, 0xbc)], variables: vec![] }]
        );
        // Moved: a pointer follows its segment, a branch keeps its distance to the same segment.
        let moved = read.load(&file, &[0x0123_0000, 0]).unwrap();
        assert_eq!(moved.word(0x0123_0000 + 0x24).unwrap(), 0x0123_0040);
        assert_eq!(moved.word(0x0123_00c0).unwrap(), 0x4800_0001 | 0x80u32.wrapping_sub(0xc0) & 0x03ff_fffc);
        assert_eq!(moved.at(0x0123_0000).unwrap().len(), 0x140, "with the zeros after its bytes");
        assert!(read.load(&file, &[0]).is_err(), "an address for each segment");
    }

    #[test]
    fn a_modules_functions_are_those_it_exports_describes_and_calls() {
        let segment = |flags, file_size| Segment { kind: LOAD, flags, address: 0, offset: 0, file_size, size: file_size as u64 };
        // Code at 0x1000: a call of the third instruction, which is a function too, and a call
        // out of the code, which is none. Data at 0x8000: two descriptors, and a pair of words
        // that is none because it names another table of contents.
        let mut code = vec![0u8; 0x20];
        code[..4].copy_from_slice(&0x4800_0009u32.to_be_bytes());
        code[4..8].copy_from_slice(&0x4bff_f001u32.to_be_bytes());
        let mut data = Vec::new();
        for word in [0x1010u32, 0x9000, 0x1018, 0x9000, 0x1004, 0x7000, 0] {
            data.extend(word.to_be_bytes());
        }
        let memory = Memory { parts: vec![(0x1000, code), (0x8000, data)] };
        let module = Module {
            relocatable: true,
            entry: 0,
            segments: vec![segment(5, 0x20), segment(6, 0x1c)],
            name: None,
            toc: 0x9000,
            exports: vec![Library { name: Some("library".to_owned()), attributes: 0, functions: vec![(7, 0x8000)], variables: vec![] }],
            imports: vec![],
            relocations: vec![],
            information: None,
        };
        let found = module.functions(&memory, &[0x1000, 0x8000]);
        let all: Vec<(u32, u32, Option<u32>)> =
            found.iter().map(|function| (function.address, function.size, function.descriptor)).collect();
        assert_eq!(all, vec![(0x1008, 8, None), (0x1010, 8, Some(0x8000)), (0x1018, 8, Some(0x8008))]);
        assert_eq!(found[1].export, Some((Some("library".to_owned()), 7)));
        // A program says its table of contents in the descriptor it starts at.
        let program = Module { relocatable: false, entry: 0x8008, toc: 0, exports: vec![], ..module };
        assert_eq!(program.contents(&memory), Some(0x9000));
        assert_eq!(program.functions(&memory, &[0x1000, 0x8000]).len(), 3);
    }

    #[test]
    fn what_is_no_program_of_this_processor_is_refused() {
        let mut file = module();
        assert!(Module::read(&file[..0x80]).is_err());
        file[19] = 20;
        assert!(Module::read(&file).unwrap_err().to_string().contains("machine 20"));
        assert!(Module::read(b"\x7fELF\x01\x02 and a 32-bit file").is_err());
    }
}
