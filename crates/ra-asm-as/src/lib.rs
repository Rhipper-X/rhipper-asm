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
//! fills in the rest for a program that is one file, and [`Object::to_elf`] writes the object as
//! the relocatable ELF file a linker reads ([`Object::to_elf64`] for the 64-bit PowerPC, whose
//! objects are of 64 bits).
//!
//! A source line is labels (`name:`), then a directive or an instruction, then a comment (`//` or
//! `;` on both machines, `#` on MIPS, `!` on the SH). The directives:
//!
//! - `.text`, `.data`, `.rodata`, `.bss` and `.section name` choose the section, and `.previous`
//!   the one before; `.section name, "flags", @type` also says what the section is, which else
//!   its name does. The flags are `a`, `w`, `x`, `M`, `S`, `T` and `R`; a group (`G`) is refused;
//! - `.global name` (or `.globl`) lets other objects see a label, and `.weak name` lets another
//!   object's take its place;
//! - `.type name, @function` and `.size name, .-name` say what a label names, for the object's
//!   table of symbols, and `.file "name"` gives the source's name there;
//! - `.comm name, size, align` asks for zeroed storage a linker makes one of for all objects that
//!   ask; `.lcomm`, or `.local name` with it, takes it in the object's own `.bss`;
//! - `.byte`, `.half` (or `.short`), `.word` (or `.long`, `.int`) and `.quad` write numbers of one,
//!   two, four and eight bytes in the machine's byte order; a `.word` may name a symbol;
//! - `.ascii "text"` writes a string's bytes, `.asciz` (or `.string`) with a zero after them;
//! - `.align n` (or `.p2align`) pads to a multiple of two to the `n`, `.balign n` to a multiple of
//!   `n`; what it pads with and the most it may pad may follow. Code of a PowerPC is padded with
//!   `nop`;
//! - `.space n` (or `.skip`, `.zero`) writes `n` bytes of zero, or of a second operand;
//! - `.ident`, `.machine`, `.loc`, `.addrsig` and the `.cfi_` lines a compiler writes are read, and
//!   nothing comes of them: an object has no tables for a debugger or for unwinding.
//!
//! A number may be an expression (`4*(2+1)`, `end-start`, `.-start`): a distance between two
//! labels of one section is a number, and on a PowerPC one from a label of the place's own section
//! to any symbol is left to the linker. A label may be a number (`1:`), which `1b` names from
//! after it and `1f` from before it, and `.` is the place a line is at. ARM's source text, which
//! has a front of its own, takes neither in its instructions.
//!
//! The `PlayStation` 2's R5900 ([`Cpu::PS2`]) and the PSP's Allegrex ([`Cpu::PSP`]) have, beside
//! their decoders' rows, forms of the assembler's own for what those rows do not spell out.
//!
//! - On the R5900: every multimedia instruction (the decoder has rows for most; `plzcw`, `pmfhl`,
//!   `pmthl`, `pext5`, `ppac5`, `padsbh` and the packed multiplies and divides are the
//!   assembler's), and the vector unit's macro mode, `vadd.xyz $vf1, $vf2, $vf3` and the rest of
//!   coprocessor 2, with `qmfc2`, `qmtc2`, `cfc2`, `ctc2`, `lqc2`, `sqc2`, `vcallms`, `vcallmsr`
//!   and `bc2f` to `bc2tl`. The decoder of the vector unit's micro mode, `ra-asm-vu`, reads every
//!   macro mode operation back but the two calls; those, the branches and the multimedia
//!   instructions without a row are from the processor's public manual and unchecked.
//! - On the Allegrex: the VFPU (`vadd.q C000, C010, C020`, `vmmul.q`, `vpfxs [x,-y,|z|,1/2]`,
//!   `lv.q C000, 0x10($4)`, `mfv $2, S000`, registers `S000`, `C010`, `R020`, `M100`, `E100`) and
//!   the FPU's operations on singles. The decoder names a VFPU word by its group alone (`vfpu0`),
//!   so it checks the group; the words the lift's tests of the VFPU run are checked one by one.
//!   The operations beyond those, the syntax of the prefixes and of `vrot`, and the names of the
//!   constants and control registers are from public documentation and unchecked.
//! - Not there: `ext` and `ins` take the decoder's operands (the first bit and the field's last
//!   bit as the word holds it), not a position and a size.
//!
//! PowerPC ([`Cpu::Ppc`], big-endian, of 32 and of 64 bits) has its rows in this crate, since
//! `ra-asm-ppc` has a disassembler and no table. The syntax is that disassembler's: `addi 3, 1, 8`,
//! `lwz 0, 20(1)`, with `r3`, `f1`, `v2` and `cr7` read as well; a comment starts at `#`; a half of
//! an address is `name@ha`, `name@h` or `name@l`. The integer machine, the branches and the
//! floating-point unit are held to that disassembler both ways. The paired singles, `AltiVec`, the
//! condition register's logic, the traps and the instructions of the system (the special
//! registers but `xer`, `lr` and `ctr`, the machine state and segment registers, the caches, the
//! translation buffer, `sync`, `isync`, `eieio`, `rfi`), the byte-reversed, string and reserving
//! loads and stores, `fsqrt`, `fres`, `frsqrte` and the moves of the floating-point status are
//! from the processors' public manuals and unchecked: no decoder here reads them back, and so are
//! the bits of a branch's `+` or `-`. Absent: those on the 32-bit processors, the data stream
//! touches and the 128-register vector unit of the Xbox 360.
//!
//! A source for the 64-bit PowerPC has what that machine's programs are made of beside code: a
//! `.quad` may name a symbol, `.quad .TOC.@tocbase` is the base of the table of contents (the
//! second doubleword of a function's descriptor in `.opd`), `.tc name[TC], value` is an entry of
//! that table, and a 16-bit operand may be a distance from it (`name@toc`, `name@toc@ha`,
//! `name@toc@l`) or from a thread's pointer to its own data (`name@tprel` and its halves).
//! [`Object::to_elf64`] writes such an object as the 64-bit ELF file its linker reads.
//! [`Object::image`] puts the table's base 0x8000 past the start of `.toc`, and sends a call of
//! a descriptor in `.opd` to the code it names.
//!
//! 32-bit ARM ([`Cpu::Arm`], little-endian: the ARM7TDMI, the ARM946E-S and the ARM11) has its
//! encodings in this crate, since `ra-asm-arm64`'s ARM and Thumb decoders read a word as an
//! operation and print no text that says every bit. The syntax is the unified one, the condition
//! last in the mnemonic: `adds r0, r1, r2, lsl #3`, `ldrbne r0, [r1, -r2, asr #2]!`,
//! `ldmia sp!, {r4-r6, pc}`, `vadd.f64 d0, d1, d2`; in Thumb the `s` says that the flags are set
//! (`movs r0, #1`, `adds r0, r1, r2`, `add sp, #8`). A comment starts at `@`. A source text
//! changes state with `.arm` and `.thumb` (or `.code 32` and `.code 16`), which pad to the
//! state's width; `ldr r0, =value` loads a word of the section's literal pool, which `.pool` (or
//! `.ltorg`) writes there and the end of the text writes at the section's end; in ARM code it
//! is a `mov` or a `mvn` when one holds the number. [`arm_text`] and [`thumb_text`] print a
//! decoded word as a line that assembles to the same operation.
//!
//! - Held to the decoders both ways: ARM state's data processing with every second source, the
//!   multiplies, the loads and stores of a word, a byte, a halfword and a pair in every
//!   addressing form, `ldm`, `stm`, `push`, `pop`, the branches, `bx`, `blx`, `svc`, `adr`, `mrs`
//!   of the program's status, the saturating sums, `clz`, the later extensions, bit fields,
//!   divides and wide moves, the exclusive pair of a word, and the VFP unit as the decoder has
//!   it (`VFPv2` and the constants of `VFPv3`); Thumb state's halfwords of `ARMv4T`, with `bkpt`,
//!   `blx`, the extensions and the byte reversals that came after, and `bl` and `blx` as their
//!   pairs of halves.
//! - From the processors' public manuals and unchecked, since the decoders have no operation for
//!   them: `msr`, `mrs` of the saved status, `mrc` and `mcr`, `swp` and `swpb`, the multiplies of
//!   halves (`smulbb`, `smlabb`, `smulwb`, `smlawb`, `smlalbb` and their kin), the long
//!   multiplies that set the flags, `ldm` and `stm` with `^`, `ldrd` and `strd` by a register,
//!   `ldrt`, `strt`, `ldrbt`, `strbt`, `pld`, the numbers of `bkpt` and `udf`, and which of
//!   `vcmp` and `vcmpe` a compare is.
//! - Absent: the divided syntax of the older Thumb assemblers, Thumb-2's two-word instructions
//!   (so `cbz`, `it` and the VFP unit in Thumb state), `cdp`, `ldc`, `stc`, `cps`, `setend`,
//!   NEON, a halfword or VFP load that names a label, and a mark on a label that it is Thumb
//!   code: a `.word` of one is its address, and the caller adds the one (`.word entry+1`).
//!   An instruction is not checked to lie at a multiple of its width unless it names an address.

mod arm;
mod elf64;
mod mips;
mod mips_allegrex;
mod mips_ext;
mod mips_r5900;
mod ppc;
mod reloc;
mod sh;
mod source;
mod text;
mod thumb;

use std::fmt;

pub use arm::{Arm, arm_text};
pub use mips::own_text;
pub use ppc::Ppc;
use ra_asm_mips::Mips;
use ra_asm_sh::Sh4;
pub use reloc::RelocKind;
pub use source::{Common, Object, Reloc, Section, SectionKind, SourceError, Symbol, SymbolKind};
pub use thumb::thumb_text;

/// The machine to assemble for, as the decoder that reads the result back: its byte order, and on
/// MIPS the processor whose rows it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cpu {
    Mips(Mips),
    Sh4(Sh4),
    /// Big-endian PowerPC, with the units the processor has beside the 32-bit machine.
    Ppc(Ppc),
    /// Little-endian 32-bit ARM, in ARM state or in Thumb state.
    Arm(Arm),
}

impl Cpu {
    /// The Nintendo 64's VR4300: big-endian MIPS III.
    pub const N64: Cpu = Cpu::Mips(Mips { big_endian: true, r5900: false, allegrex: false, vr4300: true, r3000: false });
    /// The `PlayStation` 2's R5900, little-endian, with its multimedia instructions and the vector
    /// unit's macro mode.
    pub const PS2: Cpu = Cpu::Mips(Mips { big_endian: false, r5900: true, allegrex: false, vr4300: false, r3000: false });
    /// The PSP's Allegrex, little-endian, with its VFPU.
    pub const PSP: Cpu = Cpu::Mips(Mips { big_endian: false, r5900: false, allegrex: true, vr4300: false, r3000: false });
    /// The Dreamcast's SH-4, little-endian.
    pub const DREAMCAST: Cpu = Cpu::Sh4(Sh4 { big_endian: false, double: false, pairs: false });
    /// The `GameCube`'s processor: 32-bit PowerPC with the paired singles.
    pub const GAMECUBE: Cpu = Cpu::Ppc(Ppc { doubleword: false, paired: true, vector: false });
    /// The Wii's processor, which has what the `GameCube`'s has.
    pub const WII: Cpu = Cpu::GAMECUBE;
    /// The 64-bit PowerPC with `AltiVec` of the consoles after those.
    pub const PPC64_ALTIVEC: Cpu = Cpu::Ppc(Ppc { doubleword: true, paired: false, vector: true });
    /// The `PlayStation` 3's main processor, which is one of those.
    pub const PS3: Cpu = Cpu::PPC64_ALTIVEC;
    /// 32-bit ARM in ARM state, the state the ARM handhelds and consoles start in.
    pub const ARM: Cpu = Cpu::Arm(Arm { thumb: false });
    /// 32-bit ARM in Thumb state.
    pub const THUMB: Cpu = Cpu::Arm(Arm { thumb: true });

    pub fn big_endian(self) -> bool {
        match self {
            Cpu::Mips(mips) => mips.big_endian,
            Cpu::Sh4(sh4) => sh4.big_endian,
            Cpu::Ppc(_) => true,
            Cpu::Arm(_) => false,
        }
    }

    /// The bytes of an instruction: four on MIPS, two on the SH.
    pub fn width(self) -> usize {
        match self {
            Cpu::Mips(_) | Cpu::Ppc(_) => 4,
            Cpu::Sh4(_) => 2,
            // Thumb's `bl` is two of its halfwords.
            Cpu::Arm(arm) => {
                if arm.thumb {
                    2
                } else {
                    4
                }
            }
        }
    }

    /// The word of one line at `address`, and the symbol it names when it names one.
    pub(crate) fn encode(self, line: &str, address: u64) -> Result<(u32, Option<reloc::Fixup>), Error> {
        match self {
            Cpu::Mips(mips) => mips::encode(mips, line, address),
            Cpu::Sh4(_) => sh::encode(line, address).map(|(word, fixup)| (u32::from(word), fixup)),
            Cpu::Ppc(ppc) => ppc::encode(ppc, line, address),
            Cpu::Arm(arm) => arm::encode_one(arm, line, address),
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

/// Assembles a source text: see the crate's documentation for its lines and directives. An
/// instruction's numeric target is an offset in its section, as a label is.
pub fn assemble_source(cpu: Cpu, text: &str) -> Result<Object, SourceError> {
    match cpu {
        // ARM's two states and its literal pools have a front of their own.
        Cpu::Arm(arm) => arm::source(arm, text),
        _ => source::assemble_source(cpu, text),
    }
}

/// The word of the instruction `text` at `address`: the inverse of the decoder, whose text for a
/// word assembles to that word. An SH word is the low 16 bits, and so is a Thumb halfword; the
/// pair of halves of Thumb's `bl` is the first above the second. A symbol is refused, since one
/// line has nowhere to say what it stands for; [`assemble_source`] takes those.
pub fn assemble(cpu: Cpu, text: &str, address: u64) -> Result<u32, Error> {
    match cpu.encode(text, address)? {
        (word, None) => Ok(word),
        (_, Some(fixup)) => Err(Error::Symbol(fixup.symbol)),
    }
}
