//! SuperH: the SH-4 of the Dreamcast (little-endian, with its floating-point unit) and the SH-2
//! of the Saturn (big-endian, integers only).
//!
//! [`select`] turns the legalized form into the processor's instructions over virtual
//! registers, the allocator gives those registers, and [`finish`] lays out the frame, places the
//! literal pools, fills the delay slots, widens the branches that do not reach and writes the
//! text.

mod finish;
mod select;

use crate::Error;
use crate::ir::Layout;
use crate::lir::{AbiVal, Func, V};
use crate::regalloc::{self, Code, MachInst, Machine, Reg, Role};
use crate::target::{Caps, Target};

/// A SuperH processor the back end writes code for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuperH {
    /// The SH-4, little-endian, with single and double floating point and the shifts by a
    /// register (`shad`, `shld`).
    Sh4,
    /// The SH-2, big-endian: no floating-point unit and no shift by a register.
    Sh2,
}

impl SuperH {
    pub fn big_endian(self) -> bool {
        self == SuperH::Sh2
    }

    fn fpu(self) -> bool {
        self == SuperH::Sh4
    }
}

/// The classes of the virtual registers, as the allocator numbers them.
const INT: u8 = 0;
const SINGLE: u8 = 1;
const DOUBLE: u8 = 2;

/// The registers of the machine as the allocator numbers them: `r0` to `r15`, then `fr0` to
/// `fr15`, then `dr0` to `dr14`.
const FR: u8 = 16;
const DR: u8 = 32;

/// The units a call does not keep: `r0` to `r7` and `fr0` to `fr11`.
const CALLER_SAVED: u64 = 0xff | 0x3f << 16;

/// Where a frame-relative instruction points, before the frame is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A slot of the function's own, and a number of bytes into it.
    Slot(u32, i32),
    /// A slot the allocator made.
    Spill(u32),
    /// An argument the caller left on the stack, by its offset from the stack pointer at entry.
    Incoming(u32),
    /// An argument of a call this function makes.
    Outgoing(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StackOp {
    Addr,
    Load(u8),
    Store(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Lit {
    Word(u32),
    Symbol(String, i32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Plain,
    /// A move between two registers of the class.
    Copy(u8),
    Jump(usize),
    /// To the block where `T` is `on`.
    CondJump {
        on: bool,
        to: usize,
    },
    Ret,
    Stack(StackOp, Place),
}

/// One or more instructions that stay together. The text is their lines: `{0}` is the first
/// register of `regs`, `{0h}` and `{0l}` the singles that hold the high and the low word of a
/// double, `{L}` the literal, `{U}` a label of this instruction's own and `{S}` the delay slot.
#[derive(Debug, Clone)]
struct MI {
    kind: Kind,
    text: String,
    regs: Vec<(Reg, Role)>,
    clobbers: u64,
    lit: Option<Lit>,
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
}

impl Machine<MI> for SuperH {
    fn units(&self, phys: u8) -> u64 {
        match phys {
            0..FR => 1 << phys,
            FR..DR => 1 << (16 + (phys - FR) / 2),
            _ => 1 << (16 + (phys - DR)),
        }
    }

    fn candidates(&self, class: u8) -> &[u8] {
        if class == INT { &[1, 2, 3, 7, 6, 5, 4, 8, 9, 10, 11, 12, 13, 14] } else { &[17, 18, 19, 20, 21, 16, 22, 23] }
    }

    /// `r8` to `r14`, and the units of `fr12` to `fr15`.
    fn kept(&self) -> u64 {
        0x7f00 | 0xc0_0000
    }

    fn load(&self, slot: u32, class: u8, to: Reg) -> MI {
        MI {
            kind: Kind::Stack(StackOp::Load(class), Place::Spill(slot)),
            text: String::new(),
            regs: vec![(to, Role::Def)],
            clobbers: 0,
            lit: None,
        }
    }

    fn store(&self, slot: u32, class: u8, from: Reg) -> MI {
        MI {
            kind: Kind::Stack(StackOp::Store(class), Place::Spill(slot)),
            text: String::new(),
            regs: vec![(from, Role::Use)],
            clobbers: 0,
            lit: None,
        }
    }
}

/// Where the calling convention puts one register of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Where {
    Reg(u8),
    Stack(u32),
}

struct Piece {
    v: V,
    class: u8,
    at: Where,
}

impl SuperH {
    /// Where each argument goes, and the bytes of stack they take: integers in `r4` to `r7`,
    /// singles and doubles in `fr4` to `fr11` on the SH-4, the rest on the stack in order; the
    /// address of a returned struct in `r2`. A 64-bit integer is two registers in the order of
    /// its words in memory.
    fn arguments(self, values: &[AbiVal]) -> (Vec<Piece>, u32) {
        let (mut ints, mut floats, mut stack) = (0u8, 0u8, 0u32);
        let mut pieces = Vec::new();
        let mut push = |v: V, class: u8, at: Where| pieces.push(Piece { v, class, at });
        for &value in values {
            match value {
                AbiVal::Sret(v) => push(v, INT, Where::Reg(2)),
                AbiVal::I32(v) => {
                    if ints < 4 {
                        push(v, INT, Where::Reg(4 + ints));
                        ints += 1;
                    } else {
                        push(v, INT, Where::Stack(stack));
                        stack += 4;
                    }
                }
                AbiVal::I64 { lo, hi } => {
                    let (first, second) = if self.big_endian() { (hi, lo) } else { (lo, hi) };
                    if ints + 2 <= 4 {
                        push(first, INT, Where::Reg(4 + ints));
                        push(second, INT, Where::Reg(5 + ints));
                        ints += 2;
                    } else if ints == 3 && !self.fpu() {
                        // Without a floating-point unit the value is split between the last
                        // register and the stack.
                        push(first, INT, Where::Reg(7));
                        push(second, INT, Where::Stack(stack));
                        ints = 4;
                        stack += 4;
                    } else {
                        ints = 4;
                        push(first, INT, Where::Stack(stack));
                        push(second, INT, Where::Stack(stack + 4));
                        stack += 8;
                    }
                }
                AbiVal::F32(v) => {
                    if floats < 8 {
                        // On the little-endian SH-4 the singles take the registers of each
                        // pair in the other order: `fr5`, `fr4`, `fr7`, `fr6`.
                        let quirk = u8::from(!self.big_endian());
                        push(v, SINGLE, Where::Reg(FR + 4 + (floats ^ quirk)));
                        floats += 1;
                    } else {
                        push(v, SINGLE, Where::Stack(stack));
                        stack += 4;
                    }
                }
                AbiVal::F64(v) => {
                    floats = (floats + 1) & !1;
                    if floats + 2 <= 8 {
                        push(v, DOUBLE, Where::Reg(DR + 2 + floats / 2));
                        floats += 2;
                    } else {
                        push(v, DOUBLE, Where::Stack(stack));
                        stack += 8;
                    }
                }
            }
        }
        (pieces, stack)
    }

    /// Where a result comes back: `r0`, `r0` and `r1` in the order of the words in memory,
    /// `fr0` or `dr0`.
    fn result(self, value: AbiVal) -> Vec<Piece> {
        let piece = |v, class, reg| Piece { v, class, at: Where::Reg(reg) };
        match value {
            AbiVal::I32(v) | AbiVal::Sret(v) => vec![piece(v, INT, 0)],
            AbiVal::I64 { lo, hi } => {
                let (first, second) = if self.big_endian() { (hi, lo) } else { (lo, hi) };
                vec![piece(first, INT, 0), piece(second, INT, 1)]
            }
            AbiVal::F32(v) => vec![piece(v, SINGLE, FR)],
            AbiVal::F64(v) => vec![piece(v, DOUBLE, DR)],
        }
    }
}

impl Target for SuperH {
    fn caps(&self) -> Caps {
        Caps {
            big_endian: self.big_endian(),
            float: self.fpu(),
            double: self.fpu(),
            variable_shift: *self == SuperH::Sh4,
            divide: false,
            word: 32,
            unaligned: false,
            loads_zero: false,
            stack_align: 8,
            extras: false,
        }
    }

    fn layout(&self) -> Layout {
        Layout { big_endian: self.big_endian(), i64_align: 4, f64_align: 4, ptr_bytes: 4 }
    }

    fn function(&self, func: &Func, out: &mut String) -> Result<(), Error> {
        let selected = select::select(*self, func)?;
        let mut code = Code { blocks: selected.blocks, succs: selected.succs, classes: selected.classes };
        let alloc = regalloc::allocate(&mut code, self).map_err(|message| Error::at(0, format!("{}: {message}", func.name)))?;
        finish::finish(*self, func, &code, &alloc, selected.outgoing, selected.calls, out)
    }
}
