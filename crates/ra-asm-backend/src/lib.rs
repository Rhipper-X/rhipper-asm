//! The compiler back ends: LLVM IR in, the assembly of a console processor out.
//!
//! LLVM has no back end for some console processors. A program for one of them goes through a
//! stock `clang` and `opt` as far as optimized IR, for any 32-bit target of the processor's
//! byte order, and [`compile`] takes the textual IR from there to assembly in the syntax of
//! `ra-asm-as`. The processors are [`SuperH::Sh4`] (the Dreamcast's: little-endian, with its
//! floating-point unit) and [`SuperH::Sh2`] (the Saturn's: big-endian, integers only). A third,
//! [`PowerPc64`], is of 64 bits and has a section of its own below; the rest of this page is
//! of the 32-bit ones.
//!
//! # The parts
//!
//! The reader ([`parse`]) makes a [`ir::Module`] of the source. Legalization ([`lower`]) makes
//! of each function a [`lir::Func`]: 64-bit integers as two registers, narrow integers widened
//! where their upper bits are read, addresses as arithmetic, a switch as compares, the phis as
//! moves on the edges, and what the processor lacks as calls of the helpers below; its blocks
//! are left in the order in which the fewest jumps are taken, a loop ending in its test. Those
//! two know a processor only as its [`Caps`]. A [`Target`] does the rest for one processor:
//! instruction selection over virtual registers, the linear-scan allocator of [`regalloc`], the
//! frame, and the text. A further processor is one more module with a `Target`.
//!
//! # The IR that is taken
//!
//! What `clang -O2 -ffreestanding` makes of C for a 32-bit target:
//!
//! - Types: `void`, `i1` to `i32` of any width, `i64`, `float`, `double`, `ptr`, and arrays
//!   and structs (packed or not, named or literal) in memory and in initializers. In memory an
//!   integer is of 8, 16, 32 or 64 bits.
//! - Instructions: `add sub mul udiv sdiv urem srem and or xor shl lshr ashr`, `fadd fsub fmul
//!   fdiv frem fneg`, `icmp` and `fcmp` with every predicate, `select`, `phi`, `freeze`, `trunc
//!   zext sext ptrtoint inttoptr bitcast sitofp uitofp fptosi fptoui fpext fptrunc`, `alloca` of
//!   a fixed size, `load`, `store`, `getelementptr`, `call` (direct, or through a pointer),
//!   `br`, `switch`, `ret`, `unreachable`.
//! - Intrinsics: `llvm.memcpy`, `llvm.memmove` and `llvm.memset` (as calls of the C functions),
//!   `llvm.smax smin umax umin abs` on 32 bits or fewer and on 64, `llvm.fabs`, `llvm.fmuladd`
//!   (a multiplication and then an addition, each rounded), `llvm.bswap` of 16, 32 and 64 bits,
//!   `llvm.fshl` and `llvm.fshr` of 32 and 64 bits by a constant. `llvm.lifetime.*`,
//!   `llvm.dbg.*`, `llvm.assume`, `llvm.experimental.noalias.scope.decl` and `llvm.donothing`
//!   are dropped.
//! - Constants: numbers, `null`, `undef` and `poison` (made zero), `zeroinitializer`, strings,
//!   arrays and structs, the address of a global, and `getelementptr`, `ptrtoint`, `inttoptr`
//!   and `bitcast` of one. An `add` or `sub` of two constants of 32 bits (or of a pointer's) is
//!   taken as an operand of an instruction and not in an initializer.
//! - Globals and functions: defined or declared, `internal` and `private` ones without a
//!   `.global`. `weak` and `linkonce` definitions are plain global ones. The calling
//!   conventions `ccc`, `fastcc` and `coldcc` are all the C one. `signext` and `zeroext` are
//!   acted on; `sret` puts the pointer in the register the ABI has for it.
//! - Read and not acted on: `target triple`, `source_filename`, metadata, attribute groups,
//!   the flags of instructions (`nsw`, `nuw`, `exact`, `inbounds`, fast-math flags, `tail`,
//!   `volatile`) and every attribute not named under the refusals. A load is never removed and
//!   every store is made, so `volatile` holds; fast-math flags permit nothing here.
//! - A `target datalayout` line gives the alignments of `i64` and `double` in structs and
//!   globals. Its pointers must be of 32 bits and its byte order the processor's. A module with
//!   no such line takes the processor's own layout (both aligned to 4).
//!
//! # The IR that is refused
//!
//! Anything else stops [`compile`] with an [`Error`] that has the line and names the
//! construct; nothing is guessed. Among what is refused: vectors; typed pointers (`i32*`);
//! integers wider than 64 bits, and of 33 to 63; `half`, `fp128` and the other floating-point
//! types; structs and arrays as the values of instructions, arguments or results
//! (`extractvalue`, `insertvalue`); `invoke`, `landingpad`, `resume` and the rest of exception
//! handling; `atomicrmw`, `cmpxchg`, `fence`; `va_arg`, and a function defined with a variable
//! argument list (a call of one declared so passes the arguments as any others); an `alloca`
//! whose size is not a constant, or aligned to more than 8; the argument attributes `byval`,
//! `byref`, `inalloca`, `preallocated`, `nest`, `inreg` and the `swift` ones; every calling
//! convention but the three above; inline and module-level assembly; operand bundles; aliases
//! and ifuncs; `thread_local` globals; a global with a `section` or a `comdat` of its own, and
//! a function with a `section`, a `personality`, a `gc` or prefix data; `llvm.global_ctors`
//! and `llvm.global_dtors`; every intrinsic not named above (`llvm.sqrt`, `llvm.ctlz`,
//! overflow arithmetic, `llvm.va_start` and so on); constant expressions other than those
//! above; a local read in a block that comes, in the text, before the block that defines it
//! (`clang` writes the blocks in an order that does not do this).
//!
//! An `alloca` aligned to 8 is placed at a multiple of 4: the stack pointer of these
//! processors is kept to 4, and they read a 64-bit value as two words.
//!
//! # The runtime's helpers
//!
//! Legalization calls these by name for what a processor has no instruction for. The arguments
//! and results are C's, in the C calling convention.
//!
//! Supplied here as IR, in [`RUNTIME`], to be compiled with [`compile`] for the same processor
//! and linked in (`runtime/ra_rt.c` is their source):
//!
//! - `__ra_udiv32 __ra_sdiv32 __ra_urem32 __ra_srem32`: `(i32, i32) -> i32`. No processor here
//!   is given a divide instruction by the back end.
//! - `__ra_udiv64 __ra_sdiv64 __ra_urem64 __ra_srem64`: `(i64, i64) -> i64`.
//! - `__ra_shl64 __ra_lshr64 __ra_ashr64`: `(i64, i32 count) -> i64`, for a count in a
//!   register. A count that is a constant is shifted inline.
//! - `__ra_shl32 __ra_lshr32 __ra_ashr32`: `(i32, i32 count) -> i32`, called only on a
//!   processor with no shift by a register (the SH-2).
//!
//! Supplied in [`RUNTIME_FP`], for a processor with a floating-point unit (`runtime/ra_rt_fp.c`):
//!
//! - `__ra_i64_to_f32 __ra_u64_to_f32 __ra_i64_to_f64 __ra_u64_to_f64` and `__ra_f32_to_i64
//!   __ra_f32_to_u64 __ra_f64_to_i64 __ra_f64_to_u64`.
//!
//! Named and not supplied: a program that uses them brings its own.
//!
//! - `memcpy`, `memmove`, `memset`, with C's signatures, for the three intrinsics.
//! - `fmodf` and `fmod`, for `frem`.
//! - On a processor with no floating-point unit (the SH-2), where a `float` is the 32 bits of
//!   one register and a `double` the 64 of two: `__ra_f32_add __ra_f32_sub __ra_f32_mul
//!   __ra_f32_div` (two in, one out), `__ra_f32_eq __ra_f32_gt` (two in, 0 or 1 out: equal, and
//!   greater, each false when either is not a number; every `fcmp` predicate is made of them),
//!   the same eight as `__ra_f64_*`, `__ra_f32_to_f64`, `__ra_f64_to_f32`, and
//!   `__ra_{i32,u32,i64,u64}_to_{f32,f64}` and `__ra_{f32,f64}_to_{i32,u32,i64,u64}`. The
//!   tests check that the SH-2's code calls them; none of them is run.
//!
//! # SuperH
//!
//! The calling convention is the C one of GCC for SuperH: integers and pointers in `r4` to
//! `r7` and then on the stack, results in `r0` (64 bits in `r0` and `r1`, the word at the
//! lower address in `r0`), `r8` to `r14` and `pr` kept by the callee, `r15` the stack pointer,
//! kept to a multiple of 4. On the SH-4 singles go in `fr4` to `fr11` and doubles in `dr4` to
//! `dr10`, results in `fr0` and `dr0`, and `fr12` to `fr15` are kept by the callee. A function
//! is entered and left with `fpscr` in single precision (GCC's `-m4-single`); each operation on
//! doubles switches the precision bit and switches it back.
//!
//! Constants and addresses too wide for an instruction are words of pools read relative to
//! `pc`, placed after an unconditional branch or return in reach, or inside straight code with
//! a branch over them. Every delayed branch has its slot filled with the instruction before it
//! where that is safe, and with `nop` otherwise. A conditional branch out of reach is turned
//! round over a `bra`, and a `bra` out of reach becomes a `jmp` through a pooled address. The
//! SH-2 gets no `shad`/`shld` and nothing of the floating-point unit.
//!
//! ## What is from memory and unchecked
//!
//! The encodings and the reach of each instruction are the repository's own (`ra-asm-as`
//! assembles the text and `ra-asm-sh` runs it in the tests, on both processors). These are
//! from memory of public documents, and nothing here checks them against GCC's output or a
//! console:
//!
//! - The order of single arguments on the little-endian SH-4 (`fr5`, `fr4`, `fr7`, `fr6`, and
//!   so on), and that a double takes the next whole pair.
//! - A 64-bit integer argument: in two registers in the order of its words in memory; with
//!   one register left, split between `r7` and the stack on the SH-2 and wholly on the stack
//!   on the SH-4.
//! - The pointer for a struct result in `r2`.
//! - An argument narrower than 32 bits is widened only where the IR says `signext` or
//!   `zeroext`.
//! - Which instructions the SH-2 has: the code for it uses none of `shad`, `shld`, the
//!   floating-point unit's, and otherwise only what the SH-4 code uses.
//! - The `f0x` spelling of floating-point constants in the newest LLVM (the bits of the value
//!   in its own type), which the reader takes beside the older spellings.
//!
//! # The 64-bit PowerPC
//!
//! [`PowerPc64`] is a processor LLVM does have a back end for: the target is here so that C
//! this project writes for a console of that processor needs nothing of LLVM past the IR. It
//! takes the IR of `clang --target=powerpc64-unknown-linux-gnu`, and what differs from the
//! above follows from its [`Caps`]:
//!
//! - The word is 64 bits ([`Caps::word`]): an `i64` and a pointer are one register, and the
//!   integer of two registers is the `i128`, which has `add`, `sub`, `mul`, the logic, the
//!   compares and the shifts by a constant, and no more. The data layout's pointers must be of
//!   64 bits.
//! - The processor divides, reads memory at any alignment, and aligns its stack to 16: no
//!   helper of the runtime is called, and an `alloca` may be aligned to 16.
//! - Beside the intrinsics above: `llvm.ctlz`, `llvm.ctpop`, `llvm.cttz` of 32 and 64 bits,
//!   `llvm.fma` (and `llvm.fmuladd` as one instruction), `llvm.trap`, `llvm.eh.dwarf.cfa`,
//!   `llvm.fshl` and `llvm.fshr` of 8 to 64 bits by any count, `llvm.ucmp` and `llvm.scmp`,
//!   `llvm.{uadd,usub,sadd,ssub}.sat`, and `llvm.{uadd,usub,umul,sadd,ssub,smul}.with.overflow`
//!   of integers of one register (a product: of half of one, or of a whole one).
//! - `llvm.bitreverse` of integers of one register, and `llvm.is.fpclass`.
//! - Structs and arrays of up to 64 parts as values: `extractvalue`, `insertvalue`, `load`,
//!   `store`, `phi`, `select`, `freeze`, and an argument, each part of which is an argument of
//!   its own. A function's result is never one.
//! - Inline assembly (`call ... asm`), its results a struct where there are several: the text
//!   is handed to the assembler with the operands written in. The constraints are `r`, `b`,
//!   `f`, `i`, a register by name, `=` and `=&` before one of those, a number that ties an
//!   operand to a result, and `~{...}` for what is destroyed.
//! - A value is computed once where it can be: a load of a place that was read or written just
//!   before, with nothing between that may have changed it, is not made. Every store is made,
//!   and in a function with a `volatile` load or store so is every load.
//!
//! The calling convention is the first ABI's: a function's name is its descriptor in `.opd`,
//! `r2` is the table of contents, through which every address of a global is read, arguments
//! are doublewords of one list whose first eight are `r3` to `r10`, with `f1` to `f13` for the
//! floating-point ones, a result is in `r3` or `f1`, and `r14` to `r31` and `f14` to `f31` are
//! kept by the callee. The frame is described in the target's own module. `r0`, `f0` and the
//! condition register's first field are the target's scratch; nothing is kept in the fields of
//! the condition register a callee must keep.
//!
//! The encodings are the repository's own: the tests assemble the text with `ra-asm-as` and
//! run it on `ra-asm-ppc`'s interpreter. These are from memory of the ABI's public document,
//! and nothing here checks them against another compiler's code: that a single in the list is
//! the second half of its doubleword, that a callee of any number of arguments finds its
//! floating-point ones in the list and the general registers, and the order in which a call
//! through a descriptor loads the table of contents and the environment.

#![allow(clippy::doc_markdown, reason = "SuperH is the name of the processors, not of an item")]

mod data;
mod hoist;
pub mod ir;
mod layout;
mod legalize;
mod lex;
mod lifetimes;
pub mod lir;
mod ll;
mod once;
mod ppc64;
pub mod regalloc;
mod sh;
mod target;

use std::fmt;

pub use legalize::lower;
pub use ll::parse;
pub use ppc64::PowerPc64;
pub use sh::SuperH;
pub use target::{Caps, Target};

/// What the back end does not take, or a fault of its own: the line of the source it is on
/// (zero where no one line is at fault) and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub line: u32,
    pub message: String,
}

impl Error {
    pub(crate) fn at(line: u32, message: impl Into<String>) -> Self {
        Self { line, message: message.into() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 { f.write_str(&self.message) } else { write!(f, "line {}: {}", self.line, self.message) }
    }
}

impl std::error::Error for Error {}

/// The runtime's integer helpers as a module of IR, for [`compile`] on any processor: see the
/// crate's documentation for what is in it.
pub const RUNTIME: &str = include_str!("../runtime/ra_rt.ll");

/// The runtime's conversions between 64-bit integers and floating point as a module of IR, for a
/// processor with a floating-point unit.
pub const RUNTIME_FP: &str = include_str!("../runtime/ra_rt_fp.ll");

/// Compiles a module of LLVM's textual IR to assembly for `target`.
pub fn compile(source: &str, target: &dyn Target) -> Result<String, Error> {
    let mut module = parse(source)?;
    let caps = target.caps();
    if !module.layout_given {
        module.layout = target.layout();
    } else if 8 * module.layout.ptr_bytes != u64::from(caps.word) {
        return Err(Error::at(module.layout_line, format!("a data layout whose pointers are not of {} bits", caps.word)));
    } else if module.layout.big_endian != caps.big_endian {
        return Err(Error::at(0, "the module's data layout is of the other byte order than the processor's"));
    }
    let mut out = String::new();
    for function in &module.functions {
        let func = lower(&module, function, caps)?;
        target.function(&func, &mut out)?;
    }
    data::globals(&module, &mut out)?;
    Ok(out)
}
