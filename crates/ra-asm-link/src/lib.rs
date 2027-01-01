//! The linker of console programs: it reads relocatable objects and archives of them, puts their
//! sections where a [`Layout`] says, gives every name its address, and leaves an [`Image`].
//!
//! The parts, in the order a link goes through them:
//!
//! - [`object`] reads a 32-bit ELF object, in either byte order, with relocations of either form.
//! - [`archive`] reads an `ar` archive; a member is taken only when it defines a name still wanted.
//! - [`layout`] is the description of a console's memory: its regions, which sections go where
//!   and in which order, and the names the layout itself defines. It is data, with a text form;
//!   [`Layout::n64`] and [`Layout::dreamcast`] are the two that come with the crate.
//! - [`link`] resolves the names, drops what nothing reaches (when asked), places the sections
//!   and patches them; [`reloc`] is the arithmetic of each relocation kind.
//! - [`image`] is what comes out: segments of bytes at addresses, the entry, the symbols, and a
//!   map of what went where. [`Image::to_elf`] writes it as a static ELF executable.
//!
//! Putting an image into a console's own file format is the work of another crate.
//!
//! [`ps3`] is apart from those: the `PlayStation 3`'s programs are 64-bit objects with function
//! descriptors and a table of contents, and what the loader takes is an ELF file with tables of
//! its own, so that link has its own reader and its own steps.

pub mod archive;
pub mod image;
pub mod layout;
pub mod link;
pub mod object;
pub mod ps3;
pub mod reloc;

mod elf;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

use std::fmt;

pub use archive::Archive;
pub use image::{Image, Map, Segment, Symbol, SymbolKind};
pub use layout::{Edge, Group, Layout, Mark, Output, Region};
pub use link::Linker;
pub use object::{Machine, Object};

/// A name no object defines, and one place that uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undefined {
    pub symbol: String,
    pub object: String,
    pub section: String,
}

/// A name two objects define.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Duplicate {
    pub symbol: String,
    pub first: String,
    pub second: String,
}

/// Why a link did not come out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A file that is not an object this linker reads.
    Object { name: String, what: String },
    /// A file that is not an archive, or a broken one.
    Archive { name: String, what: String },
    /// A layout's text that does not parse.
    Layout { line: usize, what: String },
    /// Names that are used and defined nowhere.
    Undefined(Vec<Undefined>),
    /// Names that are defined more than once.
    Duplicate(Vec<Duplicate>),
    /// A section the layout has no place for.
    NoPlace { object: String, section: String },
    /// A region that is too small for what goes into it.
    Full { region: String, output: String, over: u32 },
    /// A relocation that cannot be done.
    Relocation { object: String, section: String, at: u32, what: String },
    /// The entry is not defined.
    NoEntry(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Object { name, what } | Self::Archive { name, what } => write!(f, "{name}: {what}"),
            Self::Layout { line, what } => write!(f, "layout line {line}: {what}"),
            Self::Undefined(list) => {
                write!(f, "undefined:")?;
                for u in list {
                    write!(f, "\n  {} is used by {} ({}) and defined nowhere", u.symbol, u.object, u.section)?;
                }
                Ok(())
            }
            Self::Duplicate(list) => {
                write!(f, "defined twice:")?;
                for d in list {
                    write!(f, "\n  {} is defined by {} and by {}", d.symbol, d.first, d.second)?;
                }
                Ok(())
            }
            Self::NoPlace { object, section } => write!(f, "the layout has no place for {section} of {object}"),
            Self::Full { region, output, over } => write!(f, "{output} runs {over:#x} bytes past the end of {region}"),
            Self::Relocation { object, section, at, what } => write!(f, "{object} ({section}+{at:#x}): {what}"),
            Self::NoEntry(name) => write!(f, "the entry {name} is not defined"),
        }
    }
}

impl std::error::Error for Error {}

/// What every part of the crate returns.
pub type Result<T> = std::result::Result<T, Error>;
