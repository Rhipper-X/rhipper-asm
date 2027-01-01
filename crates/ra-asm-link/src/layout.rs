//! Where a console's program goes: the layout the linker follows, as data.
//!
//! A layout names the processor, the regions of memory, and a list of outputs. An output is one
//! section of the linked program; it says which region it is in, how it is aligned, and which
//! sections of the objects go into it, as groups of name patterns. The outputs of a region come
//! one after another in the order they are written. A layout also defines names: at the start or
//! the end of an output, or at a fixed address.
//!
//! The text form is one statement a line; `#` starts a comment:
//!
//! ```text
//! name <text>                       what the layout is called
//! machine mips|sh big|little        the processor and its byte order
//! entry <symbol>                    where the program starts
//! region <name> <start> <size>      a stretch of memory
//! define <symbol> <address>         a name at a fixed address
//! discard <pattern>...              sections that are left out
//! output <name> <region> [align N]  starts an output; the lines below belong to it
//!     in <pattern>...               sections that go here, object by object
//!     keep <pattern>...             the same, and never dropped as unused
//!     symbol <name> start|end [N]   a name at the output's start or end, plus N
//! ```
//!
//! A pattern is a section's whole name, or the start of one and a `*`. The pattern `COMMON`
//! stands for storage the objects only ask for by size. A section goes to the first group, in
//! the layout's order, that has a pattern for it.

use crate::object::Machine;
use crate::{Error, Result};

/// A stretch of memory outputs are placed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: String,
    pub start: u32,
    pub size: u32,
}

/// The patterns of one `in` or `keep` line. Within a group the sections keep the order of the
/// objects, whichever pattern let them in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub patterns: Vec<String>,
    /// Its sections stay even when nothing reaches them.
    pub keep: bool,
}

/// Which end of an output a name is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

/// A name an output defines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub name: String,
    pub edge: Edge,
    /// What is added to the edge's address.
    pub offset: u32,
}

/// One section of the linked program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub name: String,
    pub region: String,
    pub align: u32,
    pub groups: Vec<Group>,
    pub marks: Vec<Mark>,
}

/// A console's memory and what goes where in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub name: String,
    pub machine: Machine,
    /// The processor's words have their high byte first.
    pub big: bool,
    /// The symbol the program starts at.
    pub entry: String,
    pub regions: Vec<Region>,
    /// Names at fixed addresses.
    pub defines: Vec<(String, u32)>,
    /// Patterns of sections that are left out of the program.
    pub discard: Vec<String>,
    pub outputs: Vec<Output>,
}

/// A pattern is for a section's name: the same text, or its start before a `*`.
pub fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(start) => name.starts_with(start),
        None => pattern == name,
    }
}

/// A number as the text form writes it: decimal, or hexadecimal after `0x`.
fn number(text: &str) -> Option<u32> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

impl Layout {
    /// The Nintendo 64: big-endian MIPS, the program at `0x80000400`.
    pub fn n64() -> Self {
        Self::parse(include_str!("layouts/n64.layout")).expect("the layout that comes with the crate parses")
    }

    /// The Dreamcast: little-endian SH-4, the program at `0x8c010000`.
    pub fn dreamcast() -> Self {
        Self::parse(include_str!("layouts/dreamcast.layout")).expect("the layout that comes with the crate parses")
    }

    /// Reads a layout's text form.
    ///
    /// # Errors
    /// When a line is not a statement, a statement lacks a part, an output names a region that
    /// is not there, or the text never says the machine.
    pub fn parse(text: &str) -> Result<Self> {
        let mut layout = Self {
            name: String::new(),
            machine: Machine::Mips,
            big: false,
            entry: "_start".to_owned(),
            regions: Vec::new(),
            defines: Vec::new(),
            discard: Vec::new(),
            outputs: Vec::new(),
        };
        let mut machine = false;
        for (n, line) in text.lines().enumerate() {
            let bad = |what: &str| Error::Layout { line: n + 1, what: what.to_owned() };
            let words: Vec<&str> = line.split('#').next().unwrap_or_default().split_whitespace().collect();
            let Some((&statement, rest)) = words.split_first() else { continue };
            let patterns = || rest.iter().map(|&p| p.to_owned()).collect::<Vec<_>>();
            match (statement, rest) {
                ("name", [name]) => (*name).clone_into(&mut layout.name),
                ("machine", [which, order]) => {
                    layout.machine = match *which {
                        "mips" => Machine::Mips,
                        "sh" => Machine::Sh,
                        _ => return Err(bad("the machine is mips or sh")),
                    };
                    layout.big = match *order {
                        "big" => true,
                        "little" => false,
                        _ => return Err(bad("the byte order is big or little")),
                    };
                    machine = true;
                }
                ("entry", [symbol]) => (*symbol).clone_into(&mut layout.entry),
                ("region", [name, start, size]) => {
                    let (Some(start), Some(size)) = (number(start), number(size)) else {
                        return Err(bad("a region's start and size are numbers"));
                    };
                    if start.checked_add(size).is_none() && start.wrapping_add(size) != 0 {
                        return Err(bad("a region ends past the end of memory"));
                    }
                    layout.regions.push(Region { name: (*name).to_owned(), start, size });
                }
                ("define", [symbol, address]) => {
                    let address = number(address).ok_or_else(|| bad("a defined name's address is a number"))?;
                    layout.defines.push(((*symbol).to_owned(), address));
                }
                ("discard", [_, ..]) => layout.discard.extend(patterns()),
                ("output", [name, region, more @ ..]) => {
                    let align = match more {
                        [] => 1,
                        ["align", n] => number(n).filter(|n| n.is_power_of_two()).ok_or_else(|| bad("an alignment is a power of two"))?,
                        _ => return Err(bad("after an output's region comes `align N` or nothing")),
                    };
                    if !layout.regions.iter().any(|r| r.name == *region) {
                        return Err(bad("an output is in a region that is not defined above it"));
                    }
                    layout.outputs.push(Output {
                        name: (*name).to_owned(),
                        region: (*region).to_owned(),
                        align,
                        groups: Vec::new(),
                        marks: Vec::new(),
                    });
                }
                ("in" | "keep", [_, ..]) => {
                    let output = layout.outputs.last_mut().ok_or_else(|| bad("this line belongs below an output"))?;
                    output.groups.push(Group { patterns: patterns(), keep: statement == "keep" });
                }
                ("symbol", [name, edge, more @ ..]) => {
                    let output = layout.outputs.last_mut().ok_or_else(|| bad("this line belongs below an output"))?;
                    let edge = match *edge {
                        "start" => Edge::Start,
                        "end" => Edge::End,
                        _ => return Err(bad("a symbol is at an output's start or end")),
                    };
                    let offset = match more {
                        [] => 0,
                        [n] => number(n).ok_or_else(|| bad("what is added to a symbol is a number"))?,
                        _ => return Err(bad("a symbol line has too many parts")),
                    };
                    output.marks.push(Mark { name: (*name).to_owned(), edge, offset });
                }
                _ => return Err(bad("this is not a statement of a layout")),
            }
        }
        let end = text.lines().count();
        if !machine {
            return Err(Error::Layout { line: end, what: "the layout never says its machine".to_owned() });
        }
        if layout.outputs.is_empty() {
            return Err(Error::Layout { line: end, what: "the layout has no output".to_owned() });
        }
        Ok(layout)
    }

    /// The names the layout itself defines.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let marks = self.outputs.iter().flat_map(|o| o.marks.iter().map(|m| m.name.as_str()));
        self.defines.iter().map(|(name, _)| name.as_str()).chain(marks)
    }

    /// A section of this name is left out.
    pub fn discards(&self, section: &str) -> bool {
        self.discard.iter().any(|p| matches(p, section))
    }

    /// Where a section of this name goes: the output and the group in it.
    pub fn place_of(&self, section: &str) -> Option<(usize, usize)> {
        self.outputs.iter().enumerate().find_map(|(o, output)| {
            let group = output.groups.iter().position(|g| g.patterns.iter().any(|p| matches(p, section)))?;
            Some((o, group))
        })
    }

    pub(crate) fn region(&self, name: &str) -> &Region {
        self.regions.iter().find(|r| r.name == name).expect("an output's region was checked when the layout was made")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_layouts_parse_and_start_where_the_consoles_load() {
        let n64 = Layout::n64();
        assert_eq!((n64.machine, n64.big, n64.regions[0].start), (Machine::Mips, true, 0x8000_0400));
        assert_eq!(n64.outputs[0].name, ".text");
        assert!(n64.names().any(|n| n == "_gp"));
        let dc = Layout::dreamcast();
        assert_eq!((dc.machine, dc.big, dc.regions[0].start), (Machine::Sh, false, 0x8c01_0000));
        assert!(dc.names().any(|n| n == "___bss_start"));
    }

    #[test]
    fn a_section_goes_to_the_first_group_with_a_pattern_for_it() {
        let n64 = Layout::n64();
        assert_eq!(n64.place_of(".start"), Some((0, 0)));
        assert_eq!(n64.place_of(".text.main"), Some((0, 1)));
        assert_eq!(n64.place_of("COMMON").map(|(o, _)| n64.outputs[o].name.as_str()), Some(".bss"));
        assert_eq!(n64.place_of(".odd"), None);
        assert!(n64.discards(".reginfo") && n64.discards(".note.x") && !n64.discards(".text"));
    }

    #[test]
    fn a_broken_layout_says_which_line() {
        let err = Layout::parse("machine mips big\nregion ram 0 0x100\noutput .text rom\n").unwrap_err();
        assert!(matches!(err, Error::Layout { line: 3, .. }), "{err}");
        let err = Layout::parse("region ram 0 0x100\noutput .text ram\n").unwrap_err();
        assert!(err.to_string().contains("machine"), "{err}");
        let err = Layout::parse("machine sh little\nin .text\n").unwrap_err();
        assert!(matches!(err, Error::Layout { line: 2, .. }), "{err}");
    }
}
