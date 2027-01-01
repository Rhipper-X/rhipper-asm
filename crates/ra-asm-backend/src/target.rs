//! What a processor is to the parts before instruction selection, and what it must do after
//! them.

use crate::Error;
use crate::ir::Layout;
use crate::lir::Func;

/// What the legalizer may leave for the processor: the rest becomes calls of the runtime's
/// helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub big_endian: bool,
    /// The processor computes with singles, and with doubles.
    pub float: bool,
    pub double: bool,
    /// It shifts by a count in a register.
    pub variable_shift: bool,
    /// It divides integers of a register.
    pub divide: bool,
    /// The bits of a general register, and of a pointer: 32 or 64. An integer of twice that is
    /// two registers.
    pub word: u32,
    /// It reads and writes memory at any address, whatever the alignment of what is there.
    pub unaligned: bool,
    /// A load of fewer bits than a register has leaves the rest of the register zero.
    pub loads_zero: bool,
    /// The most a slot of the frame is aligned to, in bytes.
    pub stack_align: u32,
    /// It has selections for what only some processors have an instruction for: a count of
    /// leading zeros, a fused multiplication and addition, a trap, the stack pointer a function
    /// was entered with, and inline assembly.
    pub extras: bool,
}

/// A processor the back end writes code for. Everything before instruction selection asks it
/// only for [`Target::caps`] and [`Target::layout`].
pub trait Target {
    fn caps(&self) -> Caps;

    /// The data layout of a module that states none.
    fn layout(&self) -> Layout;

    /// The assembly of one legalized function, appended to `out`: instruction selection, register
    /// allocation, the frame and the text.
    fn function(&self, func: &Func, out: &mut String) -> Result<(), Error>;
}
