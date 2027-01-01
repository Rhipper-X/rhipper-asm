//! Coprocessor 0 of the console's R3000A: the system's registers, the exception vectors and the
//! causes. These are reached with the processor's own move instructions, not through the bus,
//! so this module only names them.
//!
//! Nothing in the repository checks this module: it is written from the public descriptions of
//! the processor.

/// The registers' numbers.
pub mod register {
    /// The breakpoint on execution's address.
    pub const BPC: u8 = 3;
    /// The breakpoint on data access's address.
    pub const BDA: u8 = 5;
    /// Where the jump that was being taken at an exception goes.
    pub const JUMP_DESTINATION: u8 = 6;
    /// The breakpoints' control.
    pub const DCIC: u8 = 7;
    /// The address that caused the last address exception.
    pub const BAD_ADDRESS: u8 = 8;
    /// The data breakpoint's mask.
    pub const BDAM: u8 = 9;
    /// The execution breakpoint's mask.
    pub const BPCM: u8 = 11;
    /// The status: interrupts, modes and the coprocessors.
    pub const STATUS: u8 = 12;
    /// The cause of the last exception and the interrupts that wait.
    pub const CAUSE: u8 = 13;
    /// Where the program goes on after an exception.
    pub const EPC: u8 = 14;
    /// The processor's type and revision.
    pub const PROCESSOR_ID: u8 = 15;
}

flags! {
    /// The status register. Its low six bits are a stack of three pairs: an exception pushes
    /// the pairs up and clears the current one, and `rfe` pops them.
    Status: u32 {
        /// Interrupts are taken.
        INTERRUPTS = 1 << 0;
        /// The mode is the user's; clear, the kernel's.
        USER = 1 << 1;
        /// Whether interrupts were taken before the last exception.
        INTERRUPTS_PREVIOUS = 1 << 2;
        /// The mode before the last exception.
        USER_PREVIOUS = 1 << 3;
        /// Whether interrupts were taken before the one before.
        INTERRUPTS_OLD = 1 << 4;
        /// The mode before the one before.
        USER_OLD = 1 << 5;
        /// The eight interrupt lines that are let through, as in [`Cause`].
        INTERRUPT_MASK = 0xff << 8;
        /// The line of the console's interrupt controller.
        HARDWARE = 1 << 10;
        /// The data cache is cut off from the bus: loads and stores reach only the cache, which
        /// is how the instruction cache is cleared.
        ISOLATE_CACHE = 1 << 16;
        /// The two caches are swapped.
        SWAP_CACHES = 1 << 17;
        /// The exception vectors are the ROM's; clear, the RAM's.
        BOOT_VECTORS = 1 << 22;
        /// Coprocessor 0 may be used in user mode.
        COP0 = 1 << 28;
        /// Coprocessor 2, the geometry engine, may be used.
        COP2 = 1 << 30;
    }
}

flags! {
    /// The cause register.
    Cause: u32 {
        /// The exception's code: five bits, see [`exception`].
        CODE = 0x1f << 2;
        /// The two software interrupts, which a program sets itself.
        SOFTWARE = 3 << 8;
        /// The interrupt lines that wait: eight bits.
        PENDING = 0xff << 8;
        /// The line of the console's interrupt controller: a device's line is latched and let
        /// through there.
        HARDWARE = 1 << 10;
        /// The coprocessor a coprocessor-unusable exception was about: two bits.
        COPROCESSOR = 3 << 28;
        /// The exception was in a branch's delay slot: the program goes on at the branch.
        BRANCH_DELAY = 1 << 31;
    }
}

/// The exception codes of the cause register.
pub mod exception {
    /// An interrupt.
    pub const INTERRUPT: u32 = 0;
    /// A load from, or a fetch at, a wrong address.
    pub const ADDRESS_LOAD: u32 = 4;
    /// A store to a wrong address.
    pub const ADDRESS_STORE: u32 = 5;
    /// A bus error on a fetch.
    pub const BUS_FETCH: u32 = 6;
    /// A bus error on a load or a store.
    pub const BUS_DATA: u32 = 7;
    /// The `syscall` instruction.
    pub const SYSCALL: u32 = 8;
    /// The `break` instruction.
    pub const BREAK: u32 = 9;
    /// An instruction the processor does not have.
    pub const RESERVED: u32 = 10;
    /// A coprocessor that is not enabled.
    pub const COPROCESSOR: u32 = 11;
    /// An addition that overflowed.
    pub const OVERFLOW: u32 = 12;
}

/// The exception code a cause register holds.
pub const fn code(cause: u32) -> u32 {
    (cause & Cause::CODE.0) >> 2
}

/// Where the processor starts.
pub const RESET_VECTOR: u32 = 0xbfc0_0000;
/// Where every exception goes while the vectors are the RAM's.
pub const EXCEPTION_VECTOR: u32 = 0x8000_0080;
/// Where a breakpoint of the debug registers goes while the vectors are the RAM's.
pub const BREAK_VECTOR: u32 = 0x8000_0040;
/// Where every exception goes while the vectors are the ROM's.
pub const BOOT_EXCEPTION_VECTOR: u32 = 0xbfc0_0180;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_five_bits_above_the_low_two() {
        assert_eq!(code(0x8000_0420), exception::SYSCALL);
        assert!(Cause(0x8000_0420).contains(Cause::BRANCH_DELAY | Cause::HARDWARE));
        assert_eq!(Status::HARDWARE.0, Cause::HARDWARE.0);
    }
}
