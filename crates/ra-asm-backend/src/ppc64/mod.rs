//! The 64-bit PowerPC, big-endian, in the first version of its ABI: the processor of the
//! consoles after the 32-bit ones, as a program of theirs is compiled.
//!
//! [`select`] turns the legalized form into the processor's instructions over virtual
//! registers, the allocator gives those registers, and [`finish`] lays out the frame, widens the
//! conditional branches that do not reach, and writes the text with the function's descriptor
//! and the entries of the table of contents it reads.

mod finish;
mod select;

use crate::Error;
use crate::ir::Layout;
use crate::lir::{AbiVal, Func, Mem, V};
use crate::regalloc::{self, Code, MachInst, Machine, Reg, Role};
use crate::target::{Caps, Target};

/// The 64-bit PowerPC the back end writes code for: the integer machine with its doubleword
/// instructions and the floating-point unit, with no vector unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PowerPc64;

/// The classes of the virtual registers, as the allocator numbers them. A single and a double
/// are both in a floating-point register, which holds either as a double.
const INT: u8 = 0;
const SINGLE: u8 = 1;
const DOUBLE: u8 = 2;

/// The registers of the machine as the allocator numbers them: `r0` to `r31`, then `f0` to
/// `f31`. Each is a unit of its own.
const FPR: u8 = 32;

/// The units a call does not keep: `r0`, `r3` to `r12`, and `f0` to `f13`.
const CALLER_SAVED: u64 = 1 | 0x1ff8 | 0x3fff << 32;
/// The units a function gives back as it got them: `r14` to `r31` and `f14` to `f31`.
const CALLEE_SAVED: u64 = 0xffff_c000 | 0xffff_c000 << 32;

/// The bytes at the bottom of a frame that are the linkage's: the back chain, the condition
/// register, the link register, two doublewords of the compiler's and the linker's, and the
/// table of contents. The arguments of a call start after them.
const HEADER: u32 = 48;
/// The registers that carry integer arguments, and the doublewords a caller always leaves for
/// them above the header.
const ARG_REGS: u32 = 8;
/// The registers that carry floating-point arguments: `f1` to `f13`.
const ARG_FLOATS: u8 = 13;

/// Where a frame-relative instruction points, before the frame is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A slot of the function's own, and a number of bytes into it.
    Slot(u32, i32),
    /// A slot the allocator made.
    Spill(u32),
    /// An argument the caller left on the stack, by its offset from the stack pointer at entry.
    Incoming(u32),
    /// The stack pointer the function was entered with.
    Entry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StackOp {
    Addr,
    /// A whole register of the class: a doubleword.
    Load(u8),
    Store(u8),
    /// A single as the four bytes an argument in memory is.
    LoadSingle,
    /// A load or a store by its name, and whether its displacement is a multiple of four.
    Access(&'static str, bool),
}

/// The bit of the condition register's first field a branch tests. The last is the one a
/// comparison of floating-point registers sets where either is a NaN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Test {
    Lt,
    Gt,
    Eq,
    Un,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Plain,
    /// A move between two registers of the class.
    Copy(u8),
    Jump(usize),
    /// To the block where the bit is `on`.
    CondJump {
        test: Test,
        on: bool,
        to: usize,
    },
    Ret,
    Stack(StackOp, Place),
}

/// One or more instructions that stay together. The text is their lines: `{0}` is the number of
/// the first register of `regs`, `{U}` a label of this instruction's own, `{T}` the offset from
/// the stack pointer of the frame's scratch doubleword, and `{A}` the label of the entry of the
/// table of contents that holds `toc`.
#[derive(Debug, Clone)]
struct MI {
    kind: Kind,
    text: String,
    regs: Vec<(Reg, Role)>,
    clobbers: u64,
    /// A symbol and a number added to it, whose address the instruction reads from the table.
    toc: Option<(String, i64)>,
}

impl MachInst for MI {
    fn regs(&self) -> &[(Reg, Role)] {
        &self.regs
    }

    fn regs_mut(&mut self) -> &mut [(Reg, Role)] {
        &mut self.regs
    }

    fn clobbers(&self) -> u64 {
        self.clobbers
    }

    fn is_copy(&self) -> bool {
        matches!(self.kind, Kind::Copy(_))
    }

    fn is_constant(&self) -> bool {
        let number = |line: &str| ["li\t", "lis\t", "ori\t", "oris\t", "clrldi\t"].iter().any(|name| line.starts_with(name));
        self.regs.len() == 1
            && self.regs[0].1 == Role::Def
            && match &self.kind {
                Kind::Stack(StackOp::Addr, _) => true,
                Kind::Plain => self.text.lines().count() <= 2 && self.text.lines().all(number),
                _ => false,
            }
    }

    fn slot(&mut self) -> Option<(&mut u32, bool)> {
        match &mut self.kind {
            Kind::Stack(op, Place::Spill(slot)) => Some((slot, matches!(op, StackOp::Load(_)))),
            _ => None,
        }
    }
}

/// The units the allocator may give: the registers a call destroys first, from the
/// lowest so that a value tends to stay where an argument came, then those a function
/// saves, from the highest down. `r0` (which reads as zero where an address is made), `r1`,
/// `r2` and `r13` are never given, and `f0` is the unit's scratch.
const INT_UNITS: [u8; 28] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 31, 30, 29, 28, 27, 26, 25, 24, 23, 22, 21, 20, 19, 18, 17, 16, 15, 14];
const FLOAT_UNITS: [u8; 31] =
    [33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 63, 62, 61, 60, 59, 58, 57, 56, 55, 54, 53, 52, 51, 50, 49, 48, 47, 46];

impl Machine<MI> for PowerPc64 {
    fn units(&self, phys: u8) -> u64 {
        1 << phys
    }

    fn candidates(&self, class: u8) -> &[u8] {
        if class == INT { &INT_UNITS } else { &FLOAT_UNITS }
    }

    fn load(&self, slot: u32, class: u8, to: Reg) -> MI {
        MI {
            kind: Kind::Stack(StackOp::Load(class), Place::Spill(slot)),
            text: String::new(),
            regs: vec![(to, Role::Def)],
            clobbers: 0,
            toc: None,
        }
    }

    fn names_slots(&self) -> bool {
        true
    }

    fn kept(&self) -> u64 {
        CALLEE_SAVED
    }

    fn store(&self, slot: u32, class: u8, from: Reg) -> MI {
        MI {
            kind: Kind::Stack(StackOp::Store(class), Place::Spill(slot)),
            text: String::new(),
            regs: vec![(from, Role::Use)],
            clobbers: 0,
            toc: None,
        }
    }
}

/// Where the calling convention puts a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Where {
    Reg(u8),
    /// The doubleword of the arguments in memory, by its number.
    Stack(u32),
}

struct Piece {
    v: V,
    class: u8,
    at: Where,
    /// The doubleword of the arguments this one is, in a register or not.
    slot: u32,
}

impl PowerPc64 {
    /// Where each argument goes, and how many doublewords they are. Each is one doubleword of
    /// the list, in the order written: the first eight in `r3` to `r10`, the rest in memory
    /// above the header. A single or a double is in the next of `f1` to `f13` as well as being
    /// a doubleword of the list, and takes no general register. The address of a returned
    /// struct is the first argument.
    fn arguments(self, values: &[AbiVal]) -> Result<(Vec<Piece>, u32), Error> {
        let (mut slot, mut floats) = (0u32, 0u8);
        let mut pieces = Vec::new();
        for &value in values {
            let (v, class) = match value {
                AbiVal::I32(v) | AbiVal::Sret(v) => (v, INT),
                AbiVal::F32(v) => (v, SINGLE),
                AbiVal::F64(v) => (v, DOUBLE),
                AbiVal::I64 { .. } => return Err(Error::at(0, "an i128 as an argument")),
            };
            let at = if class == INT {
                if slot < ARG_REGS { Where::Reg(3 + slot as u8) } else { Where::Stack(slot) }
            } else if floats < ARG_FLOATS {
                floats += 1;
                Where::Reg(FPR + floats)
            } else {
                Where::Stack(slot)
            };
            pieces.push(Piece { v, class, at, slot });
            slot += 1;
        }
        Ok((pieces, slot))
    }

    /// Where a result comes back: `r3`, or `f1`.
    fn result(self, value: AbiVal) -> Result<Piece, Error> {
        let piece = |v, class, reg| Piece { v, class, at: Where::Reg(reg), slot: 0 };
        match value {
            AbiVal::I32(v) | AbiVal::Sret(v) => Ok(piece(v, INT, 3)),
            AbiVal::F32(v) => Ok(piece(v, SINGLE, FPR + 1)),
            AbiVal::F64(v) => Ok(piece(v, DOUBLE, FPR + 1)),
            AbiVal::I64 { .. } => Err(Error::at(0, "an i128 as a result")),
        }
    }
}

impl Target for PowerPc64 {
    fn caps(&self) -> Caps {
        Caps {
            big_endian: true,
            float: true,
            double: true,
            variable_shift: true,
            divide: true,
            word: 64,
            unaligned: true,
            loads_zero: true,
            stack_align: 16,
            extras: true,
        }
    }

    fn layout(&self) -> Layout {
        Layout { big_endian: true, i64_align: 8, f64_align: 8, ptr_bytes: 8 }
    }

    fn function(&self, func: &Func, out: &mut String) -> Result<(), Error> {
        let named = |error: Error| Error::at(error.line, format!("{}: {}", func.name, error.message));
        let mut func = func.clone();
        let fours = |mem: Mem| mem == Mem::I64;
        crate::lir::forward_copies(&mut func);
        crate::lir::fold_addresses(&mut func, |off, mem| i16::try_from(off).is_ok() && (!fours(mem) || off % 4 == 0));
        crate::once::once(&mut func, self.caps());
        crate::lir::remove_dead(&mut func);
        crate::hoist::hoist(&mut func, 64, [[20, 14], [22, 14]], |op, n| {
            use crate::lir::Op::{And, Or, Xor};
            // What the selector puts in the instruction itself: a mask of one run of bits,
            // and of the logical operations only what has no sign to carry up.
            match op {
                Some(And) => u16::try_from(n).is_ok() || n == -1 || select::masked(n as u64).is_some(),
                Some(Or | Xor) => {
                    u16::try_from(n).is_ok()
                        || n == -1 && op == Some(Xor)
                        || n.trailing_zeros() >= 16 && u32::try_from(n).is_ok_and(|n| n < 1 << 31)
                }
                _ => i16::try_from(n).is_ok() || u16::try_from(n).is_ok(),
            }
        });
        let func = &func;
        let selected = select::select(*self, func).map_err(named)?;
        let mut code = Code { blocks: selected.blocks, succs: selected.succs, classes: selected.classes };
        let alloc = regalloc::allocate(&mut code, self).map_err(|message| Error::at(0, format!("{}: {message}", func.name)))?;
        finish::finish(func, &code, &alloc, &selected.frame, out)
    }
}
