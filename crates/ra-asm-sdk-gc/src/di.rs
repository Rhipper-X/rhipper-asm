//! The disc interface: the drive's commands and the DMA that brings what it reads into main
//! memory. Every register is 32 bits.
//!
//! A command is three words in the command buffers. One that brings data sets the DMA's address
//! and length too and starts with the DMA bit; the drive then fills the memory by itself.

use crate::bus::{Bus, Stuck, wait32};
use crate::map::DI;

/// The status register: the break and the interrupts.
pub const SR: u32 = DI;
/// The cover register.
pub const CVR: u32 = DI + 0x04;
/// The first command buffer: the command and its small arguments.
pub const CMDBUF0: u32 = DI + 0x08;
/// The second command buffer: for a read, where on the disc, in words of four bytes.
pub const CMDBUF1: u32 = DI + 0x0c;
/// The third command buffer: for a read, how many bytes.
pub const CMDBUF2: u32 = DI + 0x10;
/// The DMA's address in main memory, a multiple of 32.
pub const MAR: u32 = DI + 0x14;
/// The DMA's length in bytes, a multiple of 32.
pub const LENGTH: u32 = DI + 0x18;
/// The control register.
pub const CR: u32 = DI + 0x1c;
/// The four bytes of a command that answers without DMA.
pub const IMMBUF: u32 = DI + 0x20;
/// The drive's configuration, read only.
pub const CFG: u32 = DI + 0x24;

/// The status: the command is broken off.
pub const SR_BREAK: u32 = 1 << 0;
/// The status: a drive error may interrupt.
pub const SR_ERROR_ENABLE: u32 = 1 << 1;
/// The status: the drive met an error. A write of one acknowledges it.
pub const SR_ERROR: u32 = 1 << 2;
/// The status: the end of a transfer may interrupt.
pub const SR_DONE_ENABLE: u32 = 1 << 3;
/// The status: a transfer ended. A write of one acknowledges it.
pub const SR_DONE: u32 = 1 << 4;
/// The status: the end of a break may interrupt.
pub const SR_BREAK_ENABLE: u32 = 1 << 5;
/// The status: a break ended. A write of one acknowledges it.
pub const SR_BREAK_DONE: u32 = 1 << 6;

/// The cover register: the cover is open.
pub const CVR_OPEN: u32 = 1 << 0;
/// The cover register: the cover's opening or closing may interrupt.
pub const CVR_ENABLE: u32 = 1 << 1;
/// The cover register: the cover was opened or closed. A write of one acknowledges it.
pub const CVR_INTERRUPT: u32 = 1 << 2;

/// The control: the command runs; it clears when the command ends.
pub const CR_START: u32 = 1 << 0;
/// The control: the command's data goes through the DMA.
pub const CR_DMA: u32 = 1 << 1;
/// The control: the data goes to the drive, not from it.
pub const CR_WRITE: u32 = 1 << 2;

/// The command: the drive says what it is, 32 bytes through the DMA.
pub const INQUIRY: u32 = 0x1200_0000;
/// The command: read from the disc through the DMA.
pub const READ: u32 = 0xa800_0000;
/// The command: move the pickup.
pub const SEEK: u32 = 0xab00_0000;
/// The command: the last error, four bytes in the immediate buffer.
pub const REQUEST_ERROR: u32 = 0xe000_0000;
/// The command: stop the motor.
pub const STOP_MOTOR: u32 = 0xe300_0000;

/// Whether the cover is open.
pub fn cover_open(bus: &mut impl Bus) -> bool {
    bus.read32(CVR) & CVR_OPEN != 0
}

/// Reads `bytes` bytes of the disc from byte `offset`, a multiple of four, into main memory at
/// the physical address `address`; `address` and `bytes` are multiples of 32. The control
/// register is read at most `limit` times for the end. Says whether the drive read it all
/// without an error.
pub fn read(bus: &mut impl Bus, offset: u64, address: u32, bytes: u32, limit: u32) -> Result<bool, Stuck> {
    let status = bus.read32(SR) & (SR_ERROR_ENABLE | SR_DONE_ENABLE | SR_BREAK_ENABLE);
    bus.write32(SR, status | SR_ERROR | SR_DONE);
    bus.write32(CMDBUF0, READ);
    bus.write32(CMDBUF1, (offset >> 2) as u32);
    bus.write32(CMDBUF2, bytes);
    bus.write32(MAR, address);
    bus.write32(LENGTH, bytes);
    bus.write32(CR, CR_START | CR_DMA);
    wait32(bus, CR, CR_START, 0, limit)?;
    Ok(bus.read32(SR) & SR_ERROR == 0 && bus.read32(LENGTH) == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Fake, w32};

    /// Plays the drive: a read ends at once and leaves nothing to move.
    fn drive(bus: &mut Fake, access: Access) {
        if access.address == CR && access.value & CR_START != 0 {
            bus.set32(CR, 0);
            bus.set32(LENGTH, 0);
            bus.set32(SR, bus.get32(SR) & (SR_ERROR_ENABLE | SR_DONE_ENABLE | SR_BREAK_ENABLE));
        }
    }

    #[test]
    fn a_read_is_three_command_words_the_dma_and_a_wait() {
        let mut bus = Fake::new();
        bus.on_write(drive);
        bus.set32(SR, 0x2a);
        assert_eq!(read(&mut bus, 0x1_0000_0400, 0x0030_0000, 0x800, 4), Ok(true));
        assert!(bus.wrote(&[
            w32(0x0c00_6000, 0x3e),
            w32(0x0c00_6008, 0xa800_0000),
            w32(0x0c00_600c, 0x4000_0100),
            w32(0x0c00_6010, 0x800),
            w32(0x0c00_6014, 0x0030_0000),
            w32(0x0c00_6018, 0x800),
            w32(0x0c00_601c, 3),
        ]));
        bus.on_write(|bus, access| {
            if access.address == CR {
                bus.set32(CR, 0);
                bus.set32(SR, SR_ERROR);
            }
        });
        assert_eq!(read(&mut bus, 0, 0, 0x20, 4), Ok(false), "the drive met an error");
        let mut dead = Fake::new();
        assert_eq!(read(&mut dead, 0, 0, 0x20, 2), Err(Stuck { register: CR, value: 3 }));
        assert!(!cover_open(&mut dead));
        dead.set32(CVR, 1);
        assert!(cover_open(&mut dead));
    }
}
