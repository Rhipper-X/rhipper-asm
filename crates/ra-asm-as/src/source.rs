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
        for (section, &start) in self.sections.iter().zip(&starts) {
            for reloc in &section.relocs {
                let symbol = self.symbol(&reloc.symbol).ok_or_else(|| Error::Symbol(reloc.symbol.clone()))?;
                let value = (starts[symbol.section] + symbol.offset).wrapping_add_signed(reloc.addend);
                let place = start + reloc.offset;
                let (at, size) = ((place - base) as usize, reloc.kind.size());
                let word = reloc.kind.apply(read(&image, at, size, big_endian), place, value)?;
                write(&mut image, at, size, big_endian, word);
            }
        }
        Ok(image)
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
        Cpu::Mips(_) => '#',
        Cpu::Sh4(_) => '!',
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
pub fn assemble_source(cpu: Cpu, source: &str) -> Result<Object, SourceError> {
    let mut unit = Unit { cpu, sections: Vec::new(), current: None, symbols: Vec::new(), globals: Vec::new(), pending: Vec::new() };
    for (at, line) in source.lines().enumerate() {
        unit.line(at + 1, line).map_err(|error| SourceError { line: at + 1, error })?;
    }
    unit.finish()
}
