//! The link of a `PlayStation 3` program or module: relocatable 64-bit objects of the 64-bit
//! PowerPC into the ELF file the console's loader takes. A program ([`Program::new`]) is linked
//! where it runs; a module ([`Program::module`]) is linked at zero and the loader moves it.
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
//!   becomes the instruction that takes `r2` back. A jump (`b name`) there is refused: nothing
//!   would take `r2` back;
//! - makes, where the address of such a function is taken, a descriptor of the program's own, whose
//!   code is a second stub that leaves the caller's frame alone: who calls through a pointer keeps
//!   `r2` itself. So the address is not the one the exporter has for the same function;
//! - puts the base of the table of contents 0x8000 past where the table starts, and takes a
//!   thread's register to point 0x7000 past where that thread's own data starts.
//!
//! What comes out, in the order it is in memory: a segment that is read and run (the file's own
//! headers, the code, the stubs, what is only read, the tables of exported and imported
//! libraries, and the two blocks of parameters) and one that is written (data, the lists of
//! functions to run before and after the program, the descriptors, the places the loader fills,
//! the table of contents, each thread's own data, zeroed storage). Three more segments name parts
//! of those: each thread's own data, the parameters of the process, and the parameters that say
//! where the libraries' tables are.
//!
//! A module has the same two segments, each of which its loader puts where there is room, and a
//! third with the relocations that go with that. What only is read is in its second segment, not
//! its first, because code may count the distance to it from the table of contents, and only
//! within a segment is a distance kept. Its information (its name, the table of contents, where
//! the tables are) is in the first segment, and the first segment's physical address says where.
//! Its start and its stop are exports of no library, numbered [`MODULE_START`] and [`MODULE_STOP`].
//!
//! Names: a weak one gives way, and is zero (a call of it, nothing) when no object has it. Common
//! storage of one name is one, as large and as aligned as the most any object asks. A variable of
//! another module ([`Program::variable_imports`]) is reached by its whole address alone, in data, in
//! the table of contents or as two halves in the code: the loader writes each such place. The
//! linker itself gives `__init_array_start`, `__init_array_end`, `__fini_array_start` and
//! `__fini_array_end`, the bounds of two lists of doublewords, each a descriptor's address;
//! sections with a number at the end of their name come first, lowest first.
//!
//! With [`Program::drop_unreached`], a section goes that nothing reaches from the entry, the
//! exports and those two lists; so does a descriptor by itself, and an entry of the table of
//! contents, which leaves a zero. Code that finds something by its distance from another thing and
//! not by its name is not seen to reach it.
//!
//! The relocations done are `R_PPC64_ADDR32`, `_ADDR64`, `_ADDR16_LO`, `_ADDR16_HI`,
//! `_ADDR16_HA`, `_ADDR16_DS`, `_ADDR16_LO_DS`, `_REL24`, `_REL14`, `_REL32`, `_REL64`, `_TOC`,
//! `_TOC16`, `_TOC16_LO`, `_TOC16_HI`, `_TOC16_HA`, `_TOC16_DS`, `_TOC16_LO_DS`, `_TPREL16`,
//! `_TPREL16_LO`, `_TPREL16_HI`, `_TPREL16_HA`, `_TPREL16_DS`, `_TPREL16_LO_DS` and `_TPREL64`. A
//! module's loader has none for `_ADDR16_DS`, nor for a distance of 32 bits between segments.
//!
//! What is not here: archives; a second table of contents for a program whose one outgrows 64
//! kilobytes; a thread's own data in a module, or reached in any way but by its distance from the
//! thread's register; the older lists of functions to run (`.ctors`); equal strings made one;
//! tables of the firmware's own libraries, whose functions' numbers the caller gives; and the
//! sealed form a retail console asks for: what comes out is a plain, unsigned ELF file.
//!
//! The layout of the libraries' entries, of a module's information and of its relocations, and of
//! the parameters' second block, is the one this repository's reader of such files has
//! (`ra-asm-format`); the fields of the process's parameters, and the fields of those entries that
//! the reader does not look at, are from public documentation and unchecked.

mod names;
mod object;
mod tables;

use std::collections::{BTreeSet, HashMap};

use self::names::{Edge, Live, Names, Target};
use self::object::{Class, Object, Rela, SHT_NOBITS, Section, half, word};
use self::tables::Reference;
use crate::{Error, Result, Undefined};

const R_NONE: u32 = 0;
const R_ADDR32: u32 = 1;
const R_ADDR16_LO: u32 = 4;
const R_ADDR16_HI: u32 = 5;
const R_ADDR16_HA: u32 = 6;
const R_REL24: u32 = 10;
const R_REL14: u32 = 11;
const R_REL32: u32 = 26;
const R_ADDR64: u32 = 38;
const R_REL64: u32 = 44;
const R_TOC16: u32 = 47;
const R_TOC16_LO: u32 = 48;
const R_TOC16_HI: u32 = 49;
const R_TOC16_HA: u32 = 50;
const R_TOC: u32 = 51;
const R_ADDR16_DS: u32 = 56;
const R_ADDR16_LO_DS: u32 = 57;
const R_TOC16_DS: u32 = 63;
const R_TOC16_LO_DS: u32 = 64;
const R_TPREL16: u32 = 69;
const R_TPREL16_LO: u32 = 70;
const R_TPREL16_HI: u32 = 71;
const R_TPREL16_HA: u32 = 72;
const R_TPREL64: u32 = 73;
const R_TPREL16_DS: u32 = 95;
const R_TPREL16_LO_DS: u32 = 96;

/// The bytes of a descriptor in an object, and in the program.
const WIDE: u64 = 24;
const NARROW: u64 = 8;
/// The bytes of a stub.
const STUB: u64 = 32;
/// The segments of a program start at multiples of this.
const PAGE: u64 = 0x1_0000;
/// The file's header and the headers of a program's five segments.
const HEADERS: u64 = 64 + 5 * 56;
/// Where a module's first segment is in its file, after the headers of its three.
const MODULE_OFFSET: u64 = 0x100;
/// The sizes of the two blocks of parameters, and of a module's information.
const PROCESS: u64 = 0x30;
const LIBRARIES: u64 = 0x40;
const INFORMATION: u64 = 0x34;
/// How far a thread's register points past the start of that thread's own data, and the most that
/// data is aligned to: its block has a header of 48 bytes before it.
const THREAD_POINTER: u64 = 0x7000;
const THREAD_ALIGN: u64 = 16;

/// `nop`, and `ld r2, 40(r1)`, which it becomes after a call through a stub.
const NOP: u32 = 0x6000_0000;
const RESTORE: u32 = 0xe841_0028;
/// `blr`.
const RETURN: u32 = 0x4e80_0020;

/// The numbers a module's start and its stop have among the exports of no library.
pub const MODULE_START: u32 = 0xbc9a_0086;
pub const MODULE_STOP: u32 = 0xab77_9874;

/// A function of another module that the program calls, or a variable it refers to: the library
/// that has it, the name the objects call it by, and its number in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub library: String,
    pub symbol: String,
    pub id: u32,
}

/// A function the program lets others call, or a variable: the library it is of (`None` of the
/// program's own entries, such as its start), the name of its descriptor or its own, and its
/// number in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub library: Option<String>,
    pub symbol: String,
    pub id: u32,
}

/// A program or a module in the making: set what it is, add its objects, then [`Program::link`].
#[derive(Debug)]
pub struct Program {
    /// Where its first segment is linked: zero in a module.
    pub base: u32,
    /// The name of the descriptor a program starts at. A module has none: its start is an export.
    pub entry: String,
    /// The version of the development kit the parameters name.
    pub sdk_version: u32,
    /// The first thread's priority and the size of its stack.
    pub priority: i32,
    pub stack: u32,
    /// The size of the pages its heap is made of.
    pub heap_page: u32,
    /// The functions of other modules, and the variables.
    pub imports: Vec<Import>,
    pub variable_imports: Vec<Import>,
    /// What others may call, and the variables they may refer to.
    pub exports: Vec<Export>,
    pub variable_exports: Vec<Export>,
    /// Leaves out what nothing reaches.
    pub drop_unreached: bool,
    /// The name of a module.
    module: Option<String>,
    objects: Vec<Object>,
}

/// A linked program or module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    /// The ELF file.
    pub file: Vec<u8>,
    /// The address of the descriptor a program starts at; zero of a module.
    pub entry: u32,
    /// The base of its table of contents: what its code expects in `r2`.
    pub toc: u32,
    /// Every name that is not an object's own, with its address, by name. A function's is its
    /// descriptor's. A module's are as it is linked, before its loader moves it.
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

impl Default for Program {
    fn default() -> Self {
        Self::new()
    }
}

/// A relocation the loader does when it has put a module's segments in their places.
struct Move {
    at: u64,
    kind: u32,
    /// The segment the value is in, and the value as linked.
    home: u8,
    value: u64,
}

/// The two segments as they are filled.
struct Segments {
    base: u64,
    read: Vec<u8>,
    written_at: u64,
    written: Vec<u8>,
    /// Kept of a module alone.
    moves: Option<Vec<Move>>,
}

impl Segments {
    fn put(&mut self, at: u64, bytes: &[u8]) {
        let place = if at < self.written_at {
            &mut self.read[(at - self.base) as usize..]
        } else {
            &mut self.written[(at - self.written_at) as usize..]
        };
        place[..bytes.len()].copy_from_slice(bytes);
    }

    fn words(&mut self, at: u64, words: &[u32]) {
        for (n, word) in words.iter().enumerate() {
            self.put(at + 4 * n as u64, &word.to_be_bytes());
        }
    }

    /// The segment an address is in.
    fn home(&self, at: u64) -> u8 {
        u8::from(at >= self.written_at)
    }

    fn moved(&mut self, at: u64, kind: u32, home: u8, value: u64) {
        if let Some(moves) = &mut self.moves {
            moves.push(Move { at, kind, home, value });
        }
    }

    /// Writes a word that is an address of the program's own.
    fn address(&mut self, at: u64, value: u64) {
        self.words(at, &[value as u32]);
        self.moved(at, R_ADDR32, self.home(value), value);
    }
}

/// Where everything is.
struct Places {
    /// Each section's address, `None` of one that is not in the program.
    sections: Vec<Vec<Option<u64>>>,
    /// Of each section of descriptors, the place of each among those that stay.
    descriptors: HashMap<(usize, usize), Vec<u64>>,
    /// The stubs of the imported functions, then those of the ones whose address is taken.
    stubs: u64,
    /// The stub and the descriptor of each function whose address is taken, by its number.
    taken: HashMap<usize, (u64, u64)>,
    toc: u64,
    thread: u64,
    starts: (u64, u64),
    ends: (u64, u64),
}

/// A link under way.
struct Link<'a> {
    names: Names<'a>,
    live: Live,
    places: Places,
}

impl Link<'_> {
    /// The address of what a relocation names with what it adds, and whether that is a place,
    /// which moves with its segment, and not a number. A variable of another module has none.
    fn address(&self, target: Target, addend: i64) -> Option<(u64, bool)> {
        let places = &self.places;
        let at = match target {
            Target::In { object, section, offset } => {
                let start = places.sections[object][section]?;
                if let Some(slots) = places.descriptors.get(&(object, section)) {
                    // What is added to a name there counts in the object's descriptors.
                    let offset = offset.wrapping_add_signed(addend);
                    return Some((start + slots.get((offset / WIDE) as usize)? * NARROW + offset % WIDE, true));
                }
                start + offset
            }
            Target::Number(value) => return Some((value.wrapping_add_signed(addend), false)),
            Target::Nothing => return Some((0u64.wrapping_add_signed(addend), false)),
            Target::Contents => places.toc,
            Target::Edge(edge) => match edge {
                Edge::StartsBegin => places.starts.0,
                Edge::StartsEnd => places.starts.1,
                Edge::EndsBegin => places.ends.0,
                Edge::EndsEnd => places.ends.1,
            },
            Target::Function(function) => places.taken.get(&function)?.1,
            Target::Variable(_) | Target::Missing => return None,
        };
        Some((at.wrapping_add_signed(addend), true))
    }

    /// Where a call goes: to the code of a function, not to its descriptor.
    fn code(&self, target: Target, addend: i64) -> Option<(u64, bool)> {
        if let Target::In { object, section, offset } = target
            && self.names.is_descriptor(object, section)
        {
            let code = self.names.code_of(object, section, offset.wrapping_add_signed(addend))?;
            return self.address(self.names.target(object, code.symbol), code.addend);
        }
        self.address(target, addend)
    }

    /// The bytes of a section of descriptors as the console has them, two words each.
    fn descriptors(&self, o: usize, s: usize, out: &mut Segments, missing: &mut dyn FnMut(usize)) -> Result<()> {
        let (object, section) = (self.names.objects[o], &self.names.objects[o].sections[s]);
        let Some(start) = self.places.sections[o][s] else { return Ok(()) };
        let wrong = |at: u64, what: String| wrong(object, section, at, what);
        if section.size % WIDE != 0 {
            return Err(wrong(section.size, "descriptors that are not three doublewords each".to_owned()));
        }
        let slots = &self.places.descriptors[&(o, s)];
        for reloc in section.relocs.iter().filter(|reloc| self.live.holds(&self.names, o, s, reloc.at)) {
            let Some(slot) = slots.get((reloc.at / WIDE) as usize).filter(|_| reloc.at < section.size) else {
                return Err(wrong(reloc.at, "a relocation points past the end of its section".to_owned()));
            };
            let at = start + slot * NARROW;
            match (reloc.at % WIDE, reloc.kind) {
                (0, R_ADDR64) => match self.names.target(o, reloc.symbol) {
                    Target::Missing => missing(reloc.symbol),
                    Target::Function(_) | Target::Variable(_) => {
                        return Err(wrong(reloc.at, "a descriptor of what another module has".to_owned()));
                    }
                    target => match self.address(target, reloc.addend) {
                        Some((code, true)) => out.address(at, code),
                        Some((code, false)) => out.words(at, &[code as u32]),
                        None => return Err(wrong(reloc.at, "a descriptor of what is no part of the program".to_owned())),
                    },
                },
                (8, R_TOC) => out.address(at + 4, self.places.toc),
                (_, R_NONE) | (16, _) => {}
                (_, kind) => return Err(wrong(reloc.at, format!("a relocation of kind {kind} in a descriptor"))),
            }
        }
        Ok(())
    }

    /// Does one relocation of a section at `start`, whose bytes are `bytes`.
    #[allow(clippy::too_many_lines)]
    fn relocate(&self, o: usize, s: usize, reloc: &Rela, start: u64, bytes: &mut [u8], out: &mut Segments) -> Result<()> {
        let (object, section) = (self.names.objects[o], &self.names.objects[o].sections[s]);
        let wrong = |what: String| wrong(object, section, reloc.at, what);
        let name = &object.symbols[reloc.symbol].name;
        let (place, within, kind) = (start + reloc.at, reloc.at as usize, reloc.kind);
        let size = match kind {
            R_ADDR64 | R_TOC | R_REL64 | R_TPREL64 => 8,
            R_ADDR32 | R_REL24 | R_REL14 | R_REL32 => 4,
            _ => 2,
        };
        if within.checked_add(size).is_none_or(|end| end > bytes.len()) {
            return Err(wrong("a relocation points past the end of its section".to_owned()));
        }
        let target = if kind == R_TOC { Target::Contents } else { self.names.target(o, reloc.symbol) };
        let put = |bytes: &mut [u8], value: u32| bytes[within..within + 4].copy_from_slice(&value.to_be_bytes());
        let call = matches!(kind, R_REL24 | R_REL14);
        let (value, moves) = match target {
            // The loader writes the place.
            Target::Variable(_) => return Ok(()),
            // A call of a weak name nobody has does nothing, and a jump there comes back.
            Target::Nothing if kind == R_REL24 => {
                let calls = word(bytes, within).is_some_and(|word| word & 1 != 0);
                put(bytes, if calls { NOP } else { RETURN });
                return Ok(());
            }
            Target::Nothing if call => return Err(wrong(format!("a branch on a condition to {name}, which is weak and defined nowhere"))),
            Target::Function(stub) if call => {
                if kind == R_REL14 || word(bytes, within).is_none_or(|word| word & 1 == 0) {
                    return Err(wrong(format!("a jump to {name}, of another module, which only a call (`bl`) comes back from")));
                }
                if word(bytes, within + 4) != Some(NOP) {
                    return Err(wrong(format!("a call of {name}, of another module, with no `nop` after it")));
                }
                bytes[within + 4..within + 8].copy_from_slice(&RESTORE.to_be_bytes());
                (self.places.stubs + STUB * stub as u64, true)
            }
            target if call => {
                self.code(target, reloc.addend).ok_or_else(|| wrong("a call of a descriptor that names no code".to_owned()))?
            }
            target => self.address(target, reloc.addend).ok_or_else(|| wrong(format!("{name} is no part of the program")))?,
        };

        let module = out.moves.is_some();
        // The segment the value is in. What is added may point past its end.
        let home =
            if call { moves.then(|| out.home(value)) } else { self.address(target, 0).filter(|found| found.1).map(|(at, _)| out.home(at)) };
        // A distance is kept when both ends move together.
        let kept = |with: u8| !module || home == Some(with);
        let apart = || wrong(format!("the distance to {name}, which is in the other segment of a module, and those are moved apart"));
        // What the value counts from, of the relocations that are not of an address.
        let counted = match kind {
            R_TOC16 | R_TOC16_LO | R_TOC16_HI | R_TOC16_HA | R_TOC16_DS | R_TOC16_LO_DS => {
                if !kept(1) {
                    return Err(apart());
                }
                value.wrapping_sub(self.places.toc)
            }
            R_TPREL16 | R_TPREL16_LO | R_TPREL16_HI | R_TPREL16_HA | R_TPREL16_DS | R_TPREL16_LO_DS | R_TPREL64 => {
                let of_a_thread = matches!(target, Target::In { object, section, .. }
                    if matches!(self.names.objects[object].sections[section].class(), Some(Class::ThreadData | Class::ThreadZero)));
                if !of_a_thread {
                    return Err(wrong(format!("{name} is not in a thread's own data")));
                }
                value.wrapping_sub(self.places.thread + THREAD_POINTER)
            }
            R_REL24 | R_REL14 | R_REL32 => {
                if !kept(out.home(place)) {
                    return Err(apart());
                }
                value.wrapping_sub(place)
            }
            R_REL64 => value.wrapping_sub(place),
            _ => value,
        };
        // A module's loader writes each address, and a distance from a place to the other segment.
        if module {
            let crosses = kind == R_REL64 && home != Some(out.home(place));
            let absolute =
                matches!(kind, R_ADDR64 | R_TOC | R_ADDR32 | R_ADDR16_LO | R_ADDR16_HI | R_ADDR16_HA | R_ADDR16_LO_DS | R_ADDR16_DS);
            match home {
                Some(_) if kind == R_ADDR16_DS => {
                    return Err(wrong(format!("the address of {name} in 16 bits, which a module's loader does not write")));
                }
                Some(home) if absolute || crosses => out.moved(place, if kind == R_TOC { R_ADDR64 } else { kind }, home, value),
                None if crosses => return Err(apart()),
                _ => {}
            }
        }

        let signed = counted.cast_signed();
        let fits = || {
            i16::try_from(signed)
                .map(|value| u64::from(value.cast_unsigned()))
                .map_err(|_| wrong(format!("{signed:#x} does not fit 16 bits")))
        };
        let held = match kind {
            R_ADDR64 | R_TOC | R_REL64 | R_TPREL64 => {
                bytes[within..within + 8].copy_from_slice(&counted.to_be_bytes());
                return Ok(());
            }
            R_ADDR32 => {
                put(bytes, u32::try_from(value).map_err(|_| wrong(format!("{value:#x} does not fit four bytes")))?);
                return Ok(());
            }
            R_REL32 => {
                let distance = i32::try_from(signed).map_err(|_| wrong(format!("{value:#x} is out of reach from {place:#x}")))?;
                put(bytes, distance.cast_unsigned());
                return Ok(());
            }
            R_REL24 | R_REL14 => {
                let (bits, mask) = if kind == R_REL24 { (26, 0x03ff_fffc) } else { (16, 0xfffc) };
                if signed & 3 != 0 || !(-(1i64 << (bits - 1))..1i64 << (bits - 1)).contains(&signed) {
                    return Err(wrong(format!("a branch to {value:#x} does not reach from {place:#x}")));
                }
                let old = word(bytes, within).unwrap_or(0);
                put(bytes, old & !mask | signed as u32 & mask);
                return Ok(());
            }
            R_TOC16 | R_TPREL16 | R_ADDR16_DS | R_TOC16_DS | R_TPREL16_DS => fits()?,
            R_ADDR16_LO | R_TOC16_LO | R_TPREL16_LO | R_ADDR16_LO_DS | R_TOC16_LO_DS | R_TPREL16_LO_DS => counted,
            R_ADDR16_HI | R_TOC16_HI | R_TPREL16_HI => counted >> 16,
            R_ADDR16_HA | R_TOC16_HA | R_TPREL16_HA => counted.wrapping_add(0x8000) >> 16,
            kind => return Err(wrong(format!("a relocation of kind {kind}, which this linker does not do"))),
        };
        let held = if matches!(kind, R_ADDR16_DS | R_ADDR16_LO_DS | R_TOC16_DS | R_TOC16_LO_DS | R_TPREL16_DS | R_TPREL16_LO_DS) {
            // The low two bits of the half are the instruction's own.
            if held & 3 != 0 {
                return Err(wrong(format!("{value:#x} is no multiple of four")));
            }
            held & 0xfffc | u64::from(half(bytes, within).unwrap_or(0) & 3)
        } else {
            held
        };
        bytes[within..within + 2].copy_from_slice(&(held as u16).to_be_bytes());
        Ok(())
    }
}

fn wrong(object: &Object, section: &Section, at: u64, what: String) -> Error {
    Error::Relocation { object: object.name.clone(), section: section.name.clone(), at: at as u32, what }
}

/// A place that refers to another module's variable, before the program has its addresses: the
/// section, the offset there, the relocation the loader does and what it adds.
type Use = (usize, usize, u64, u32, u32);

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
            variable_imports: Vec::new(),
            exports: Vec::new(),
            variable_exports: Vec::new(),
            drop_unreached: false,
            module: None,
            objects: Vec::new(),
        }
    }

    /// A module of a name of at most 27 bytes, which a program loads. What it starts and stops by
    /// are exports of no library, numbered [`MODULE_START`] and [`MODULE_STOP`].
    pub fn module(name: &str) -> Self {
        Self { base: 0, entry: String::new(), module: Some(name.to_owned()), ..Self::new() }
    }

    /// Adds an object, which is linked in whether anything names it or not, unless
    /// [`Program::drop_unreached`] is set.
    ///
    /// # Errors
    /// When the file is not a relocatable 64-bit object of the 64-bit PowerPC.
    pub fn add(&mut self, name: &str, file: &[u8]) -> Result<()> {
        self.objects.push(Object::parse(name, file)?);
        Ok(())
    }

    /// The names that are reached whatever else is: where it starts and what others may use.
    fn roots(&self) -> Vec<&str> {
        let exports = self.exports.iter().chain(&self.variable_exports).map(|export| export.symbol.as_str());
        self.module.is_none().then_some(self.entry.as_str()).into_iter().chain(exports).collect()
    }

    /// What the live relocations ask of other modules: the functions whose address is taken, and
    /// for each variable the places that refer to it.
    fn uses(&self, names: &Names<'_>, live: &Live) -> Result<(BTreeSet<usize>, Vec<Vec<Use>>)> {
        let (mut taken, mut variables) = (BTreeSet::new(), vec![Vec::new(); self.variable_imports.len()]);
        for (o, object) in names.objects.iter().enumerate() {
            for (s, section) in object.sections.iter().enumerate() {
                if section.class().is_none_or(|class| class == Class::Descriptors) {
                    continue;
                }
                for reloc in section.relocs.iter().filter(|reloc| reloc.kind != R_NONE && live.holds(names, o, s, reloc.at)) {
                    match names.target(o, reloc.symbol) {
                        Target::Function(function) if !matches!(reloc.kind, R_REL24 | R_REL14 | R_TOC) => {
                            taken.insert(function);
                        }
                        Target::Variable(variable) => {
                            // Of a doubleword the loader writes the lower word: the upper is zero.
                            let (kind, further) = match reloc.kind {
                                R_ADDR32 => (R_ADDR32, 0),
                                R_ADDR64 => (R_ADDR32, 4),
                                R_ADDR16_LO | R_ADDR16_HA => (reloc.kind, 0),
                                kind => {
                                    let name = &object.symbols[reloc.symbol].name;
                                    let what = format!(
                                        "{name}, a variable of another module, in a relocation of kind {kind}, which the loader does not do"
                                    );
                                    return Err(wrong(object, section, reloc.at, what));
                                }
                            };
                            variables[variable].push((o, s, reloc.at + further, kind, reloc.addend as u32));
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok((taken, variables))
    }

    /// Links what was added.
    ///
    /// # Errors
    /// Names undefined or defined twice, a relocation that cannot be done, no entry, or an export
    /// that nothing defines.
    #[allow(clippy::too_many_lines)]
    pub fn link(&self) -> Result<Linked> {
        let common = Object::of_commons(&names::commons(&self.objects));
        let objects: Vec<&Object> = self.objects.iter().chain([&common]).collect();
        let libraries = self.libraries();
        let order =
            |function: bool| libraries.iter().flat_map(move |(_, functions, variables)| if function { functions } else { variables });
        let stub_of: HashMap<&str, usize> =
            order(true).enumerate().map(|(stub, &import)| (self.imports[import].symbol.as_str(), stub)).collect();
        let variable_of = order(false).enumerate().map(|(n, &import)| (self.variable_imports[import].symbol.as_str(), n)).collect();
        let names = Names::new(objects, stub_of.clone(), variable_of)?;
        let live = if self.drop_unreached { Live::from(&names, &self.roots()) } else { Live::all() };
        let (taken, uses) = self.uses(&names, &live)?;

        // The sections of each kind that stay, object by object; the functions to run by their turn.
        let mut by_class: HashMap<Class, Vec<(usize, usize)>> = HashMap::new();
        let mut descriptors: HashMap<(usize, usize), Vec<u64>> = HashMap::new();
        for (o, object) in names.objects.iter().enumerate() {
            for (s, section) in object.sections.iter().enumerate() {
                let Some(class) = section.class().filter(|_| live.holds_some(o, s)) else { continue };
                let refused = |what: String| Error::Object { name: object.name.clone(), what };
                if section.kind != SHT_NOBITS && section.bytes.len() as u64 != section.size {
                    return Err(refused(format!("{} is shorter than it says", section.name)));
                }
                match class {
                    Class::ThreadData | Class::ThreadZero if self.module.is_some() && section.size != 0 => {
                        return Err(refused(format!("{}: a module has no data of a thread's own here", section.name)));
                    }
                    Class::ThreadData | Class::ThreadZero if section.align > THREAD_ALIGN => {
                        return Err(refused(format!(
                            "{} asks for more than the {THREAD_ALIGN} bytes a thread's own data is aligned to",
                            section.name
                        )));
                    }
                    Class::Starts | Class::Ends if section.size % 8 != 0 => {
                        return Err(refused(format!("{} is not a list of doublewords", section.name)));
                    }
                    Class::Descriptors => {
                        let mut count = 0;
                        let slots = (0..section.size / WIDE).map(|n| {
                            let slot = count;
                            count += u64::from(live.holds(&names, o, s, n * WIDE));
                            slot
                        });
                        let mut slots: Vec<u64> = slots.collect();
                        // The last is how many there are.
                        slots.push(count);
                        descriptors.insert((o, s), slots);
                    }
                    _ => {}
                }
                by_class.entry(class).or_default().push((o, s));
            }
        }
        for class in [Class::Starts, Class::Ends] {
            by_class.entry(class).or_default().sort_by_key(|&(o, s)| names.objects[o].sections[s].turn());
        }

        // Where each section goes, class by class.
        let mut sections: Vec<Vec<Option<u64>>> = names.objects.iter().map(|object| vec![None; object.sections.len()]).collect();
        let mut place = |class: Class, mut at: u64| -> u64 {
            for &(o, s) in by_class.get(&class).into_iter().flatten() {
                let section = &names.objects[o].sections[s];
                at = at.next_multiple_of(section.align);
                sections[o][s] = Some(at);
                at += descriptors.get(&(o, s)).and_then(|slots| slots.last()).map_or(section.size, |count| count * NARROW);
            }
            at
        };
        let module = self.module.is_some();
        let base = u64::from(self.base);
        let code_end = place(Class::Code, if module { base } else { (base + HEADERS).next_multiple_of(16) });
        let stubs_at = code_end.next_multiple_of(4);
        let stubs_end = stubs_at + STUB * (self.imports.len() + taken.len()) as u64;
        let read_end = if module { stubs_end } else { place(Class::Read, stubs_end) };
        let tables_at = read_end.next_multiple_of(4);
        let none: Vec<Vec<Reference>> = uses.iter().map(|list| vec![Reference { kind: 0, at: 0, added: 0 }; list.len()]).collect();
        let tables_size = self.tables(0, 0, &none, &|_| 0).bytes.len() as u64;
        let parameters_at = (tables_at + tables_size).next_multiple_of(8);
        let read_size = parameters_at + if module { INFORMATION } else { PROCESS + LIBRARIES } - base;
        // At least a byte further on, so that an address at the end of the first is not the second's.
        let written_at = (base + read_size + 1).next_multiple_of(PAGE);
        let data_at = if module { place(Class::Read, written_at) } else { written_at };
        let starts_at = place(Class::Data, data_at).next_multiple_of(8);
        let starts_end = place(Class::Starts, starts_at);
        let ends_end = place(Class::Ends, starts_end);
        let taken_at = place(Class::Descriptors, ends_end).next_multiple_of(8);
        let places_at = taken_at + NARROW * taken.len() as u64;
        let contents_at = (places_at + 4 * self.imports.len() as u64).next_multiple_of(8);
        let contents_end = place(Class::Contents, contents_at);
        let toc = contents_at + 0x8000;
        let thread_at = contents_end.next_multiple_of(THREAD_ALIGN);
        let thread_data_end = place(Class::ThreadData, thread_at);
        let thread_end = place(Class::ThreadZero, thread_data_end);
        let written_end = place(Class::Zero, thread_end);
        if written_end > u64::from(u32::MAX) {
            return Err(Error::Full { region: "the process's addresses".to_owned(), output: "the program".to_owned(), over: u32::MAX });
        }

        let taken: HashMap<usize, (u64, u64)> = (0u64..)
            .zip(&taken)
            .map(|(n, &function)| (function, (stubs_at + STUB * (self.imports.len() as u64 + n), taken_at + NARROW * n)))
            .collect();
        let places = Places {
            sections,
            descriptors,
            stubs: stubs_at,
            taken,
            toc,
            thread: thread_at,
            starts: (starts_at, starts_end),
            ends: (starts_end, ends_end),
        };
        let link = Link { names, live, places };
        let (names, places) = (&link.names, &link.places);
        let mut out = Segments {
            base,
            read: vec![0; read_size as usize],
            written_at,
            written: vec![0; (thread_data_end - written_at) as usize],
            moves: module.then(Vec::new),
        };

        let mut undefined: Vec<Undefined> = Vec::new();
        for (o, object) in names.objects.iter().enumerate() {
            for (s, section) in object.sections.iter().enumerate() {
                let Some(at) = places.sections[o][s].filter(|_| section.kind != SHT_NOBITS) else { continue };
                let mut missing = |symbol: usize| {
                    let name = &object.symbols[symbol].name;
                    if !undefined.iter().any(|u| u.symbol == *name && u.object == object.name) {
                        undefined.push(Undefined { symbol: name.clone(), object: object.name.clone(), section: section.name.clone() });
                    }
                };
                if section.class() == Some(Class::Descriptors) {
                    link.descriptors(o, s, &mut out, &mut missing)?;
                    continue;
                }
                let mut bytes = section.bytes.clone();
                for reloc in section.relocs.iter().filter(|reloc| reloc.kind != R_NONE && link.live.holds(names, o, s, reloc.at)) {
                    let target = names.target(o, reloc.symbol);
                    if target == Target::Missing && reloc.kind != R_TOC {
                        missing(reloc.symbol);
                        continue;
                    }
                    // The code's name is defined nowhere, which the descriptor's own section says.
                    if let Target::In { object, section, offset } = target
                        && names.is_descriptor(object, section)
                        && let Some(code) = names.code_of(object, section, offset.wrapping_add_signed(reloc.addend))
                        && names.target(object, code.symbol) == Target::Missing
                    {
                        continue;
                    }
                    link.relocate(o, s, reloc, at, &mut bytes, &mut out)?;
                }
                out.put(at, &bytes);
            }
        }
        if !undefined.is_empty() {
            return Err(Error::Undefined(undefined));
        }

        // What others may use, and where the program starts, has to be there, and to be of its kind.
        let of_kind = |name: &str, function: bool| match names.by_name(name) {
            target @ Target::In { object, section, .. } if names.is_descriptor(object, section) == function => link.address(target, 0),
            _ => None,
        };
        let entry = match of_kind(&self.entry, true) {
            Some((entry, _)) if !module => entry,
            _ if module => 0,
            _ => return Err(Error::NoEntry(self.entry.clone())),
        };
        for (exports, function) in [(&self.exports, true), (&self.variable_exports, false)] {
            if let Some(export) = exports.iter().find(|export| of_kind(&export.symbol, function).is_none()) {
                return Err(Error::NoEntry(export.symbol.clone()));
            }
        }

        // The stubs: the place's address in `r12`, the descriptor's from there, then its two words.
        let stubs = (0..self.imports.len()).map(|stub| (stub, stubs_at + STUB * stub as u64, 0xf841_0028));
        for (stub, at, keeps) in stubs.chain(places.taken.iter().map(|(&stub, &(at, _))| (stub, at, NOP))) {
            let place = places_at + 4 * stub as u64;
            let (upper, lower) = ((place.wrapping_add(0x8000) >> 16) as u32 & 0xffff, place as u32 & 0xffff);
            out.words(
                at,
                &[0x3980_0000, 0x658c_0000 | upper, 0x818c_0000 | lower, keeps, 0x800c_0000, 0x804c_0004, 0x7c09_03a6, 0x4e80_0420],
            );
            out.moved(at + 6, R_ADDR16_HA, 1, place);
            out.moved(at + 10, R_ADDR16_LO, 1, place);
        }
        for &(stub, descriptor) in places.taken.values() {
            out.address(descriptor, stub);
            out.address(descriptor + 4, toc);
        }

        let references: Vec<Vec<Reference>> = uses
            .iter()
            .map(|list| {
                let at =
                    |&(o, s, at, kind, added): &Use| places.sections[o][s].map(|start| Reference { kind, at: (start + at) as u32, added });
                list.iter().filter_map(at).collect()
            })
            .collect();
        let address_of = |name: &str| link.address(names.by_name(name), 0).map_or(0, |(address, _)| address as u32);
        let tables = self.tables(tables_at as u32, places_at as u32, &references, &address_of);
        out.put(tables_at, &tables.bytes);
        for &at in &tables.addresses {
            let value = u64::from(word(&tables.bytes, at).unwrap_or(0));
            out.address(tables_at + at as u64, value);
        }
        let split = tables_at + tables.exported as u64;
        let bounds = [tables_at, split, split, tables_at + tables.entries as u64];

        let file = if let Some(name) = &self.module {
            if name.len() > 27 || name.contains('\0') {
                return Err(Error::Object { name: name.clone(), what: "a module's name has at most 27 bytes".to_owned() });
            }
            // The module's information: its attributes and its version, its name, the base of its
            // table of contents, and the bounds of the tables.
            out.words(parameters_at, &[0x0000_0101]);
            out.put(parameters_at + 4, name.as_bytes());
            for (at, value) in (parameters_at + 0x20..).step_by(4).zip(std::iter::once(toc).chain(bounds)) {
                out.address(at, value);
            }
            module_file(&mut out, parameters_at, written_end)
        } else {
            let process =
                [PROCESS as u32, 0x13bc_c5f6, 0x0033_0000, self.sdk_version, self.priority.cast_unsigned(), self.stack, self.heap_page];
            out.words(parameters_at, &process);
            out.words(parameters_at + PROCESS, &[LIBRARIES as u32, 0x1b43_4cec, 4, 0]);
            out.words(parameters_at + PROCESS + 0x10, &bounds.map(|bound| bound as u32));
            let thread = [thread_at, thread_data_end - thread_at, thread_end - thread_at];
            program_file(&mut out, entry, parameters_at, written_end, thread)
        };

        let mut symbols: Vec<(String, u32)> = names
            .globals
            .keys()
            .filter_map(|&name| match names.by_name(name) {
                Target::In { object, section, offset } if !link.live.holds(names, object, section, offset) => None,
                target => link.address(target, 0).map(|(address, _)| (name.to_owned(), address as u32)),
            })
            .collect();
        symbols.sort();
        let mut stubs: Vec<(String, u32)> =
            stub_of.iter().map(|(&name, &stub)| (name.to_owned(), (stubs_at + STUB * stub as u64) as u32)).collect();
        stubs.sort_by_key(|&(_, address)| address);
        Ok(Linked { file, entry: entry as u32, toc: toc as u32, symbols, stubs })
    }
}

/// The file's header and those of its segments: of each its kind, flags, offset, address, physical
/// address, size in the file, size in memory and alignment.
fn headers(kind: u16, entry: u64, segments: &[[u64; 8]]) -> Vec<u8> {
    let mut head = vec![0x7f, b'E', b'L', b'F', 2, 2, 1, 0x66, 0, 0, 0, 0, 0, 0, 0, 0];
    head.extend_from_slice(&kind.to_be_bytes());
    head.extend_from_slice(&[0, 21, 0, 0, 0, 1]);
    for value in [entry, 64, 0] {
        head.extend_from_slice(&value.to_be_bytes());
    }
    head.extend_from_slice(&[0; 4]);
    for value in [64, 56, segments.len() as u16, 0, 0, 0] {
        head.extend_from_slice(&value.to_be_bytes());
    }
    for [kind, flags, rest @ ..] in segments {
        head.extend_from_slice(&(*kind as u32).to_be_bytes());
        head.extend_from_slice(&(*flags as u32).to_be_bytes());
        for value in rest {
            head.extend_from_slice(&value.to_be_bytes());
        }
    }
    head
}

/// A program's file: its headers, which are in its first segment, and the two segments' bytes.
fn program_file(out: &mut Segments, entry: u64, parameters: u64, end: u64, [thread, in_file, in_memory]: [u64; 3]) -> Vec<u8> {
    let (base, read, written_at, written) = (out.base, out.read.len() as u64, out.written_at, out.written.len() as u64);
    let written_offset = read.next_multiple_of(PAGE);
    let head = headers(
        2,
        entry,
        &[
            [1, 5, 0, base, base, read, read, PAGE],
            [1, 6, written_offset, written_at, written_at, written, end - written_at, PAGE],
            [7, 4, written_offset + (thread - written_at), thread, thread, in_file, in_memory, THREAD_ALIGN],
            [0x6000_0001, 0, parameters - base, parameters, parameters, PROCESS, PROCESS, 8],
            [0x6000_0002, 0, parameters + PROCESS - base, parameters + PROCESS, parameters + PROCESS, LIBRARIES, LIBRARIES, 4],
        ],
    );
    let mut file = std::mem::take(&mut out.read);
    file[..head.len()].copy_from_slice(&head);
    if written != 0 {
        file.resize(written_offset as usize, 0);
        file.append(&mut out.written);
    }
    file
}

/// A module's file: its headers, the two segments' bytes, and the relocations, each the place as
/// an offset in its segment, the value's segment and the place's, the kind, and the value as an
/// offset in its own.
fn module_file(out: &mut Segments, information: u64, end: u64) -> Vec<u8> {
    let (base, read, written_at, written) = (out.base, out.read.len() as u64, out.written_at, out.written.len() as u64);
    let written_offset = (MODULE_OFFSET + read).next_multiple_of(16);
    let moves_offset = (written_offset + written).next_multiple_of(8);
    let start = |home: u8| if home == 0 { base } else { written_at };
    let mut rows = Vec::new();
    for Move { at, kind, home, value } in out.moves.take().unwrap_or_default() {
        let of = out.home(at);
        rows.extend_from_slice(&(at - start(of)).to_be_bytes());
        rows.extend_from_slice(&[0, 0, home, of]);
        rows.extend_from_slice(&kind.to_be_bytes());
        rows.extend_from_slice(&value.wrapping_sub(start(home)).to_be_bytes());
    }
    let mut file = headers(
        0xffa4,
        0,
        &[
            // Where the information is, as an offset of the file, is the first's physical address.
            [1, 5, MODULE_OFFSET, base, MODULE_OFFSET + (information - base), read, read, PAGE],
            [1, 6, written_offset, written_at, 0, written, end - written_at, PAGE],
            [0x7000_00a4, 0, moves_offset, 0, 0, rows.len() as u64, 0, 8],
        ],
    );
    file.resize(MODULE_OFFSET as usize, 0);
    file.append(&mut out.read);
    file.resize(written_offset as usize, 0);
    file.append(&mut out.written);
    file.resize(moves_offset as usize, 0);
    file.append(&mut rows);
    file
}
