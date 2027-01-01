//! The RSP's registers. The RSP is the RCP's own small processor, with a data memory and an
//! instruction memory of 4 KiB each. A program copies a task into them, sets the program
//! counter and clears the halt; the RSP then runs until it breaks off.
//!
//! The status register is written as commands, a bit each, so a write changes only what it
//! names.

use crate::bus::{Bus, Stuck, wait_clear};
use crate::map::{SP, SP_PC};

/// The address in the RSP's memories of a transfer: twelve bits, and bit twelve for the
/// instruction memory.
pub const MEMORY_ADDRESS: u32 = SP;
/// The address in RDRAM of a transfer.
pub const RAM_ADDRESS: u32 = SP + 0x04;
/// A write starts a transfer from RDRAM to the RSP's memory, see [`transfer`].
pub const TO_RSP_LENGTH: u32 = SP + 0x08;
/// A write starts a transfer from the RSP's memory to RDRAM.
pub const TO_RAM_LENGTH: u32 = SP + 0x0c;
/// The status, written as [`StatusWrite`].
pub const STATUS: u32 = SP + 0x10;
/// Whether a second transfer is waiting; read only.
pub const DMA_FULL: u32 = SP + 0x14;
/// Whether a transfer runs; read only.
pub const DMA_BUSY: u32 = SP + 0x18;
/// A flag both processors can take: a read gives it and sets it, a write of zero frees it.
pub const SEMAPHORE: u32 = SP + 0x1c;
/// The RSP's program counter: twelve bits, into the instruction memory.
pub const PC: u32 = SP_PC;
/// The self test of the instruction memory.
pub const SELF_TEST: u32 = SP_PC + 0x04;

/// The bits of the memory address register.
pub const MEMORY_ADDRESS_MASK: u32 = 0x1fff;
/// The bit of a memory address that picks the instruction memory.
pub const INSTRUCTION_MEMORY: u32 = 0x1000;
/// The bits of an address the RDRAM address register keeps.
pub const RAM_ADDRESS_MASK: u32 = 0x00ff_ffff;
/// The bits of the program counter.
pub const PC_MASK: u32 = 0xfff;

flags! {
    /// What a read of the status register holds.
    Status: u32 {
        /// The RSP stands still.
        HALT = 1 << 0;
        /// The RSP ran into a break instruction.
        BROKE = 1 << 1;
        /// A transfer runs.
        DMA_BUSY = 1 << 2;
        /// A second transfer is waiting.
        DMA_FULL = 1 << 3;
        /// A single word is on its way.
        IO_FULL = 1 << 4;
        /// The RSP halts after each instruction.
        SINGLE_STEP = 1 << 5;
        /// A break raises the RSP's interrupt.
        INTERRUPT_ON_BREAK = 1 << 6;
        /// The eight signals, free for a task and a program to use between them.
        SIGNALS = 0xff << 7;
    }
}

flags! {
    /// What a write of the status register does.
    StatusWrite: u32 {
        /// Lets the RSP run.
        CLEAR_HALT = 1 << 0;
        /// Stops the RSP.
        SET_HALT = 1 << 1;
        /// Forgets the break.
        CLEAR_BROKE = 1 << 2;
        /// Lowers the RSP's interrupt line.
        CLEAR_INTERRUPT = 1 << 3;
        /// Raises the RSP's interrupt line.
        SET_INTERRUPT = 1 << 4;
        /// Leaves single stepping.
        CLEAR_SINGLE_STEP = 1 << 5;
        /// Enters single stepping.
        SET_SINGLE_STEP = 1 << 6;
        /// A break no longer raises the interrupt.
        CLEAR_INTERRUPT_ON_BREAK = 1 << 7;
        /// A break raises the interrupt.
        SET_INTERRUPT_ON_BREAK = 1 << 8;
    }
}

impl Status {
    /// Signal `index` of the eight.
    pub const fn signal(index: u32) -> Self {
        Self(1 << (7 + (index & 7)))
    }
}

impl StatusWrite {
    /// Clears signal `index` of the eight.
    pub const fn clear_signal(index: u32) -> Self {
        Self(1 << (9 + 2 * (index & 7)))
    }

    /// Sets signal `index` of the eight.
    pub const fn set_signal(index: u32) -> Self {
        Self(1 << (10 + 2 * (index & 7)))
    }
}

/// The word a length register takes: `count` rows of `length` bytes each, with `skip` bytes of
/// RDRAM left out between two rows. The hardware rounds a row up to eight bytes.
pub const fn transfer(length: u32, count: u32, skip: u32) -> u32 {
    (length.wrapping_sub(1) & 0xfff) | ((count.wrapping_sub(1) & 0xff) << 12) | ((skip & 0xfff) << 20)
}

/// The status.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read(STATUS))
}

/// Waits until no transfer runs or waits, for at most `limit` reads of the status.
pub fn wait(bus: &mut impl Bus, limit: u32) -> Result<(), Stuck> {
    wait_clear(bus, STATUS, Status::DMA_BUSY.0 | Status::DMA_FULL.0, limit).map(|_| ())
}

/// Copies `length` bytes from `ram`, a physical address in RDRAM, to `memory`, an address in
/// the RSP's memories, and waits for the copy to end.
pub fn load(bus: &mut impl Bus, memory: u32, ram: u32, length: u32, limit: u32) -> Result<(), Stuck> {
    wait(bus, limit)?;
    bus.write(MEMORY_ADDRESS, memory & MEMORY_ADDRESS_MASK);
    bus.write(RAM_ADDRESS, ram & RAM_ADDRESS_MASK);
    bus.write(TO_RSP_LENGTH, transfer(length, 1, 0));
    wait(bus, limit)
}

/// Copies `length` bytes from the RSP's memories to RDRAM and waits for the copy to end.
pub fn store(bus: &mut impl Bus, memory: u32, ram: u32, length: u32, limit: u32) -> Result<(), Stuck> {
    wait(bus, limit)?;
    bus.write(MEMORY_ADDRESS, memory & MEMORY_ADDRESS_MASK);
    bus.write(RAM_ADDRESS, ram & RAM_ADDRESS_MASK);
    bus.write(TO_RAM_LENGTH, transfer(length, 1, 0));
    wait(bus, limit)
}

/// Starts the RSP at `pc` of its instruction memory. With `interrupt` a break raises its
/// interrupt line, which is how a program learns that a task ended.
pub fn run(bus: &mut impl Bus, pc: u32, interrupt: bool) {
    bus.write(PC, pc & PC_MASK);
    let on_break = if interrupt { StatusWrite::SET_INTERRUPT_ON_BREAK } else { StatusWrite::CLEAR_INTERRUPT_ON_BREAK };
    bus.write(STATUS, (StatusWrite::CLEAR_HALT | StatusWrite::CLEAR_BROKE | on_break).0);
}

/// Stops the RSP.
pub fn halt(bus: &mut impl Bus) {
    bus.write(STATUS, StatusWrite::SET_HALT.0);
}

/// Lowers the RSP's interrupt line.
pub fn acknowledge(bus: &mut impl Bus) {
    bus.write(STATUS, StatusWrite::CLEAR_INTERRUPT.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_signal_s_bits_follow_the_fixed_ones() {
        assert_eq!(Status::signal(0).0, 0x80);
        assert_eq!(Status::signal(7).0, 0x4000);
        assert_eq!(StatusWrite::clear_signal(0).0, 0x200);
        assert_eq!(StatusWrite::set_signal(0).0, 0x400);
        assert_eq!(StatusWrite::clear_signal(7).0, 0x0080_0000);
        assert_eq!(StatusWrite::set_signal(7).0, 0x0100_0000);
    }

    #[test]
    fn a_transfer_s_word_holds_a_length_a_count_and_a_skip() {
        assert_eq!(transfer(0x1000, 1, 0), 0xfff);
        assert_eq!(transfer(8, 4, 16), 0x0100_3007);
    }

    #[test]
    fn a_task_is_loaded_into_the_instruction_memory_and_started() {
        let mut bus = Fake::new();
        bus.reply(STATUS, 0x5);
        assert_eq!(load(&mut bus, INSTRUCTION_MEMORY, 0x8020_0000, 0x1000, 10), Ok(()));
        run(&mut bus, 0, true);
        assert!(bus.wrote(&[
            (0x0404_0000, 0x1000),
            (0x0404_0004, 0x0020_0000),
            (0x0404_0008, 0xfff),
            (0x0408_0000, 0),
            (0x0404_0010, 0x105),
        ]));
        assert_eq!(bus.reads(STATUS), 3);
    }

    #[test]
    fn the_way_back_uses_the_other_length_register() {
        let mut bus = Fake::new();
        assert_eq!(store(&mut bus, 0x40, 0x3000, 0x40, 10), Ok(()));
        halt(&mut bus);
        acknowledge(&mut bus);
        assert!(bus.wrote(&[(MEMORY_ADDRESS, 0x40), (RAM_ADDRESS, 0x3000), (0x0404_000c, 0x3f), (STATUS, 2), (STATUS, 8),]));
    }
}
