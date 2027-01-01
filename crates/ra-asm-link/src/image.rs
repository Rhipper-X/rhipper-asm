//! What a link leaves: the program as segments of bytes at addresses, where it starts, its
//! symbols, and the map of what went where.

use std::fmt;

use crate::object::Machine;

/// One output of the layout with something in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// The output's name in the layout.
    pub name: String,
    pub address: u32,
    /// How much memory it takes.
    pub size: u32,
    pub align: u32,
    /// Its bytes; empty when it is zeroed storage, which a loader clears and a file leaves out.
    pub bytes: Vec<u8>,
    pub write: bool,
    pub execute: bool,
}

impl Segment {
    /// It is zeroed storage with no bytes of its own.
    pub fn zeroed(&self) -> bool {
        self.bytes.is_empty() && self.size != 0
    }

    /// The address just past it.
    pub fn end(&self) -> u32 {
        self.address.wrapping_add(self.size)
    }
}

/// What a symbol is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Object,
    /// Neither, or the object did not say.
    Other,
}

/// A name of the linked program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub address: u32,
    pub size: u32,
    pub kind: SymbolKind,
    /// Other objects saw it; a local one is only its own object's.
    pub global: bool,
    /// The index of the segment it is in; none for a fixed address and for a name of the layout.
    pub segment: Option<usize>,
}

/// One section of an object in an output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub object: String,
    pub section: String,
    pub address: u32,
    pub size: u32,
}

/// One output of the layout, also an empty one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapOutput {
    pub name: String,
    pub address: u32,
    pub size: u32,
    pub pieces: Vec<Piece>,
}

/// What went where. Its `Display` is the map as text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Map {
    pub outputs: Vec<MapOutput>,
    /// The sections that were dropped because nothing reached them: object and section.
    pub dropped: Vec<(String, String)>,
    /// The global names and their addresses, by address.
    pub symbols: Vec<(u32, String)>,
}

impl fmt::Display for Map {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for output in &self.outputs {
            writeln!(f, "{:#010x} {:#010x} {}", output.address, output.size, output.name)?;
            for piece in &output.pieces {
                writeln!(f, "    {:#010x} {:#010x} {} ({})", piece.address, piece.size, piece.object, piece.section)?;
            }
        }
        if !self.dropped.is_empty() {
            writeln!(f, "dropped, nothing reaches them:")?;
            for (object, section) in &self.dropped {
                writeln!(f, "    {object} ({section})")?;
            }
        }
        writeln!(f, "symbols:")?;
        for (address, name) in &self.symbols {
            writeln!(f, "    {address:#010x} {name}")?;
        }
        Ok(())
    }
}

/// A linked program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub machine: Machine,
    /// The words have their high byte first.
    pub big: bool,
    /// The processor's flags of the first object, for the header of an ELF file.
    pub flags: u32,
    /// The address the program starts at.
    pub entry: u32,
    /// The outputs with something in them, in the layout's order.
    pub segments: Vec<Segment>,
    /// The global names by name, then each object's local ones.
    pub symbols: Vec<Symbol>,
    pub map: Map,
}

impl Image {
    /// The address of a global name.
    pub fn symbol(&self, name: &str) -> Option<u32> {
        self.symbols.iter().find(|s| s.global && s.name == name).map(|s| s.address)
    }

    /// The segment of this name.
    pub fn segment(&self, name: &str) -> Option<&Segment> {
        self.segments.iter().find(|s| s.name == name)
    }

    /// The program as one run of bytes, as a console's loader copies it: from the lowest segment
    /// with bytes to the end of the highest one, with zeros between them. The first part is the
    /// address of the first byte. Zeroed storage past the last bytes is left out.
    pub fn flat(&self) -> (u32, Vec<u8>) {
        let with_bytes = || self.segments.iter().filter(|s| !s.bytes.is_empty());
        let Some(start) = with_bytes().map(|s| s.address).min() else { return (self.entry, Vec::new()) };
        let end = with_bytes().map(Segment::end).max().unwrap_or(start);
        let mut bytes = vec![0; (end - start) as usize];
        for segment in with_bytes() {
            let at = (segment.address - start) as usize;
            bytes[at..at + segment.bytes.len()].copy_from_slice(&segment.bytes);
        }
        (start, bytes)
    }

    /// The program as a static ELF executable: a program header for each run of segments, a
    /// section for each segment, and the symbols.
    pub fn to_elf(&self) -> Vec<u8> {
        crate::elf::write(self)
    }
}
