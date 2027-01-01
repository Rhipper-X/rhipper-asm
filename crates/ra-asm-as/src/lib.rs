//! The assembler: the decoders' row tables read the other way. The text a decoder prints for a
//! word assembles back to that word, on MIPS (every processor `ra-asm-mips` has rows for) and on
//! the SH-4.
//!
//! [`assemble`] turns one instruction's text at an address into its word. The syntax is the
//! decoder's: `addiu\t$sp, $sp, -0x18` on MIPS, `mov.l\tr1,@(8,r2)` on the SH; a branch's operand
//! is the address it goes to.
//!
//! [`assemble_source`] turns a source text into an [`Object`]: the bytes of its sections, the
//! symbols its labels define, and a [`Reloc`] for each place that names a symbol the assembler
//! could not fill in. A branch to a label of the same section is filled in; an absolute address,
//! or a symbol of another section or of no section, is left to the linker. [`Object::image`]
//! fills in the rest for a program that is one file.
//!
//! A source line is labels (`name:`), then a directive or an instruction, then a comment (`//` or
//! `;` on both machines, `#` on MIPS, `!` on the SH). The directives:
//!
//! - `.text`, `.data`, `.rodata`, `.bss` and `.section name` choose the section;
//! - `.global name` (or `.globl`) lets other objects see a label;
//! - `.byte`, `.half` (or `.short`), `.word` (or `.long`, `.int`) and `.quad` write numbers of one,
//!   two, four and eight bytes in the machine's byte order; a `.word` may name a symbol;
//! - `.ascii "text"` writes a string's bytes, `.asciz` (or `.string`) with a zero after them;
//! - `.align n` pads to a multiple of two to the `n`, `.balign n` to a multiple of `n`;
//! - `.space n` (or `.skip`) writes `n` bytes of zero, or of a second operand.

mod mips;
mod reloc;
mod sh;
mod source;
mod text;

use std::fmt;

pub use mips::own_text;
use ra_asm_mips::Mips;
use ra_asm_sh::Sh4;
pub use reloc::RelocKind;
pub use source::{Object, Reloc, Section, SourceError, Symbol, assemble_source};

/// The machine to assemble for, as the decoder that reads the result back: its byte order, and on
/// MIPS the processor whose rows it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cpu {
    Mips(Mips),
    Sh4(Sh4),
}

impl Cpu {
    /// The Nintendo 64's VR4300: big-endian MIPS III.
    pub const N64: Cpu = Cpu::Mips(Mips { big_endian: true, r5900: false, allegrex: false, vr4300: true, r3000: false });
    /// The Dreamcast's SH-4, little-endian.
    pub const DREAMCAST: Cpu = Cpu::Sh4(Sh4 { big_endian: false, double: false, pairs: false });

    pub fn big_endian(self) -> bool {
        match self {
            Cpu::Mips(mips) => mips.big_endian,
            Cpu::Sh4(sh4) => sh4.big_endian,
        }
    }

    /// The bytes of an instruction: four on MIPS, two on the SH.
    pub fn width(self) -> usize {
        match self {
            Cpu::Mips(_) => 4,
            Cpu::Sh4(_) => 2,
        }
    }

    /// The word of one line at `address`, and the symbol it names when it names one.
    pub(crate) fn encode(self, line: &str, address: u64) -> Result<(u32, Option<reloc::Fixup>), Error> {
        match self {
            Cpu::Mips(mips) => mips::encode(mips, line, address),
            Cpu::Sh4(_) => sh::encode(line, address).map(|(word, fixup)| (u32::from(word), fixup)),
        }
    }
}

/// Why a line does not assemble.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No instruction of the machine has this name.
    Mnemonic(String),
    /// The instruction has no form that takes these operands.
    Operands(String),
    /// A value does not fit its field, or an address is out of reach or off its alignment.
    Range(String),
    /// A symbol where only a number can be, or a symbol nothing defines.
    Symbol(String),
    /// Not a directive, or not operands of the directive.
    Directive(String),
    /// A label defined twice.
    Duplicate(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Mnemonic(name) => write!(f, "no instruction is named `{name}`"),
            Error::Operands(what) => write!(f, "no form of the instruction takes these operands: {what}"),
            Error::Range(what) => write!(f, "out of range: {what}"),
            Error::Symbol(name) => write!(f, "the symbol `{name}` has no address here"),
            Error::Directive(what) => write!(f, "not a directive the assembler has: {what}"),
            Error::Duplicate(name) => write!(f, "the label `{name}` is defined twice"),
        }
    }
}

impl std::error::Error for Error {}

/// The word of the instruction `text` at `address`: the inverse of the decoder, whose text for a
/// word assembles to that word. An SH word is the low 16 bits. A symbol is refused, since one line
/// has nowhere to say what it stands for; [`assemble_source`] takes those.
pub fn assemble(cpu: Cpu, text: &str, address: u64) -> Result<u32, Error> {
    match cpu.encode(text, address)? {
        (word, None) => Ok(word),
        (_, Some(fixup)) => Err(Error::Symbol(fixup.symbol)),
    }
}
