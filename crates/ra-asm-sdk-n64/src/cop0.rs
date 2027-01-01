//! Coprocessor 0 of the VR4300: the system's registers, the exception vectors and the causes.
//! These are reached with the processor's own move instructions, not through the bus, so this
//! module only names them.

/// The registers' numbers.
pub mod register {
    /// The TLB entry a read or write of the TLB uses.
    pub const INDEX: u8 = 0;
    /// A TLB entry picked at random, for a refill.
    pub const RANDOM: u8 = 1;
    /// The even page of a TLB entry.
    pub const ENTRY_LO0: u8 = 2;
    /// The odd page of a TLB entry.
    pub const ENTRY_LO1: u8 = 3;
    /// A pointer into a page table for the address that missed.
    pub const CONTEXT: u8 = 4;
    /// The page size of a TLB entry.
    pub const PAGE_MASK: u8 = 5;
    /// The TLB entries the random register leaves alone.
    pub const WIRED: u8 = 6;
    /// The address that caused the last address exception.
    pub const BAD_ADDRESS: u8 = 8;
    /// A counter that goes up at half the processor's clock.
    pub const COUNT: u8 = 9;
    /// The address and the address space of a TLB entry.
    pub const ENTRY_HI: u8 = 10;
    /// When the counter reaches this, the timer interrupt is raised; a write lowers it.
    pub const COMPARE: u8 = 11;
    /// The status: interrupts, modes and the coprocessors.
    pub const STATUS: u8 = 12;
    /// The cause of the last exception and the interrupts that wait.
    pub const CAUSE: u8 = 13;
    /// Where the program goes on after an exception.
    pub const EPC: u8 = 14;
    /// The processor's type and revision.
    pub const PROCESSOR_ID: u8 = 15;
    /// The processor's configuration.
    pub const CONFIG: u8 = 16;
    /// The address of the last linked load.
    pub const LINKED_ADDRESS: u8 = 17;
    /// The low part of the watched address, and what is watched.
    pub const WATCH_LO: u8 = 18;
    /// The high part of the watched address.
    pub const WATCH_HI: u8 = 19;
    /// The context register for 64-bit addresses.
    pub const EXTENDED_CONTEXT: u8 = 20;
    /// The parity of the cache, which this processor does not check.
    pub const PARITY_ERROR: u8 = 26;
    /// The cache error, which this processor never raises.
    pub const CACHE_ERROR: u8 = 27;
    /// The low part of a cache tag.
    pub const TAG_LO: u8 = 28;
    /// The high part of a cache tag.
    pub const TAG_HI: u8 = 29;
    /// Where the program goes on after an error exception.
    pub const ERROR_EPC: u8 = 30;
}

flags! {
    /// The status register.
    Status: u32 {
        /// Interrupts are taken.
        INTERRUPTS = 1 << 0;
        /// An exception is being handled: interrupts wait and the mode is the kernel's.
        EXCEPTION_LEVEL = 1 << 1;
        /// An error is being handled.
        ERROR_LEVEL = 1 << 2;
        /// The mode: two bits, zero for the kernel.
        MODE = 0x3 << 3;
        /// 64-bit addresses in user mode.
        USER_64 = 1 << 5;
        /// 64-bit addresses in supervisor mode.
        SUPERVISOR_64 = 1 << 6;
        /// 64-bit addresses in kernel mode.
        KERNEL_64 = 1 << 7;
        /// The eight interrupt lines that are let through, as in [`Cause`].
        INTERRUPT_MASK = 0xff << 8;
        /// The last cache instruction hit.
        CACHE_HIT = 1 << 18;
        /// The processor was reset without its power going off.
        SOFT_RESET = 1 << 20;
        /// Two TLB entries matched.
        TLB_SHUTDOWN = 1 << 21;
        /// The exception vectors are the boot ROM's.
        BOOT_VECTORS = 1 << 22;
        /// User mode runs with the other byte order.
        REVERSE_ENDIAN = 1 << 25;
        /// The floating point unit has all 32 registers of 64 bits.
        FLOAT_64 = 1 << 26;
        /// The low power mode.
        REDUCED_POWER = 1 << 27;
        /// Coprocessor 0 is usable outside the kernel.
        COP0 = 1 << 28;
        /// The floating point unit is usable.
        COP1 = 1 << 29;
    }
}

flags! {
    /// The cause register. The interrupt lines are the same bits in the status register's mask.
    Cause: u32 {
        /// The exception's code: five bits, see [`Exception`].
        CODE = 0x1f << 2;
        /// The first software interrupt.
        SOFTWARE0 = 1 << 8;
        /// The second software interrupt.
        SOFTWARE1 = 1 << 9;
        /// The RCP's interrupt: any line the MIPS interface lets through.
        RCP = 1 << 10;
        /// The cartridge's interrupt.
        CARTRIDGE = 1 << 11;
        /// The reset button was pressed: the console resets in half a second.
        PRE_RESET = 1 << 12;
        /// The development board's read line.
        DEBUG_READ = 1 << 13;
        /// The development board's write line.
        DEBUG_WRITE = 1 << 14;
        /// The timer: the counter reached the compare register.
        TIMER = 1 << 15;
        /// Which coprocessor was unusable: two bits.
        COPROCESSOR = 0x3 << 28;
        /// The exception came in a branch's delay slot: the return address is the branch.
        BRANCH_DELAY = 1 << 31;
    }
}

/// An exception's code, as the cause register holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exception {
    /// An interrupt.
    Interrupt = 0,
    /// A write to a page the TLB marks clean.
    TlbModified = 1,
    /// No valid TLB entry for a read or a fetch.
    TlbLoad = 2,
    /// No valid TLB entry for a write.
    TlbStore = 3,
    /// A bad address on a read or a fetch.
    AddressLoad = 4,
    /// A bad address on a write.
    AddressStore = 5,
    /// A bus error on a fetch.
    BusFetch = 6,
    /// A bus error on a read or a write.
    BusData = 7,
    /// A system call.
    Syscall = 8,
    /// A breakpoint.
    Breakpoint = 9,
    /// An instruction the processor does not have.
    Reserved = 10,
    /// A coprocessor that is not usable.
    Coprocessor = 11,
    /// An arithmetic overflow.
    Overflow = 12,
    /// A trap instruction.
    Trap = 13,
    /// A floating point exception.
    Float = 15,
    /// The watched address was touched.
    Watch = 23,
}

impl Exception {
    /// The exception a cause register holds, or `None` for a code the processor does not raise.
    pub const fn of(cause: u32) -> Option<Self> {
        Some(match (cause & Cause::CODE.0) >> 2 {
            0 => Self::Interrupt,
            1 => Self::TlbModified,
            2 => Self::TlbLoad,
            3 => Self::TlbStore,
            4 => Self::AddressLoad,
            5 => Self::AddressStore,
            6 => Self::BusFetch,
            7 => Self::BusData,
            8 => Self::Syscall,
            9 => Self::Breakpoint,
            10 => Self::Reserved,
            11 => Self::Coprocessor,
            12 => Self::Overflow,
            13 => Self::Trap,
            15 => Self::Float,
            23 => Self::Watch,
            _ => return None,
        })
    }
}

/// Where the processor goes for an exception: addresses of the fixed segments.
pub mod vector {
    /// A reset or a non-maskable interrupt: the start of the PIF's ROM.
    pub const RESET: u32 = 0xbfc0_0000;
    /// A TLB miss on a 32-bit address.
    pub const TLB_REFILL: u32 = 0x8000_0000;
    /// A TLB miss on a 64-bit address.
    pub const EXTENDED_TLB_REFILL: u32 = 0x8000_0080;
    /// A cache error, through the uncached segment.
    pub const CACHE_ERROR: u32 = 0xa000_0100;
    /// Everything else, interrupts too.
    pub const GENERAL: u32 = 0x8000_0180;
    /// The base the vectors above move to while the status register asks for the boot ROM's.
    pub const BOOT_BASE: u32 = 0xbfc0_0200;
    /// The room each vector has before the next.
    pub const SIZE: u32 = 0x80;
}

/// What the processor identifies as: a VR4300.
pub const PROCESSOR_ID: u32 = 0x0b00;
/// The bits of the identity that name the processor, without its revision.
pub const PROCESSOR_ID_MASK: u32 = 0xff00;
/// How many TLB entries the processor has.
pub const TLB_ENTRIES: u32 = 32;
/// How fast the counter goes up: half the processor's clock.
pub const COUNT_RATE: u32 = crate::map::CPU_CLOCK / 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rcp_s_line_is_the_third_of_the_eight() {
        assert_eq!(Cause::RCP.0, 0x400);
        assert!(Status::INTERRUPT_MASK.contains(Status(Cause::RCP.0)));
        assert_eq!(Status::INTERRUPT_MASK.0, 0xff00);
        assert_eq!((Status::EXCEPTION_LEVEL | Status::ERROR_LEVEL).0, 6);
    }

    #[test]
    fn a_cause_register_s_code_names_the_exception() {
        assert_eq!(Exception::of(0x0000_0400), Some(Exception::Interrupt));
        assert_eq!(Exception::of(0x8000_0020), Some(Exception::Syscall));
        assert_eq!(Exception::of(Exception::Watch as u32 * 4), Some(Exception::Watch));
        assert_eq!(Exception::of(14 << 2), None);
        assert_eq!(Cause::CODE.0, 0x7c);
    }

    #[test]
    fn the_vectors_lie_in_the_fixed_segments() {
        assert_eq!(crate::map::physical(vector::RESET), Some(crate::map::PIF_ROM));
        assert_eq!(vector::GENERAL - vector::EXTENDED_TLB_REFILL, 2 * vector::SIZE);
        assert_eq!(COUNT_RATE, 46_875_000);
    }
}
