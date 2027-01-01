//! The command processor and the pixel engine, the two ends of the graphics processor that
//! have registers of their own. The command processor reads the graphics FIFO out of main
//! memory; the pixel engine says when what was drawn is done. Every register is 16 bits, and an
//! address in the FIFO is two of them, the low half first.

use crate::bus::Bus;
use crate::map::{CP, PE};
use crate::pi;

/// The command processor's status.
pub const SR: u32 = CP;
/// The command processor's control.
pub const CR: u32 = CP + 0x02;
/// A write of a set bit clears the FIFO's overflow or underflow.
pub const CLEAR: u32 = CP + 0x04;
/// The token the pixel engine last met.
pub const TOKEN: u32 = CP + 0x0e;
/// The bounding box of what was drawn: left, then right, top and bottom, two bytes apart.
pub const BOUNDING_BOX: u32 = CP + 0x10;
/// The FIFO's first address.
pub const FIFO_BASE: u32 = CP + 0x20;
/// The FIFO's last address.
pub const FIFO_END: u32 = CP + 0x24;
/// The fill above which the FIFO says it is nearly full.
pub const FIFO_HIGH: u32 = CP + 0x28;
/// The fill below which the FIFO says it has room again.
pub const FIFO_LOW: u32 = CP + 0x2c;
/// The bytes written and not yet read.
pub const FIFO_DISTANCE: u32 = CP + 0x30;
/// Where the processor writes next.
pub const FIFO_WRITE: u32 = CP + 0x34;
/// Where the graphics processor reads next.
pub const FIFO_READ: u32 = CP + 0x38;
/// The address at which reading stops, when that is enabled.
pub const FIFO_BREAK: u32 = CP + 0x3c;

/// The status: the FIFO is fuller than its high mark.
pub const SR_OVERFLOW: u16 = 1 << 0;
/// The status: the FIFO is emptier than its low mark.
pub const SR_UNDERFLOW: u16 = 1 << 1;
/// The status: the graphics processor has read everything.
pub const SR_READ_IDLE: u16 = 1 << 2;
/// The status: the graphics processor has run every command it read.
pub const SR_COMMAND_IDLE: u16 = 1 << 3;
/// The status: reading stopped at the break address.
pub const SR_BREAK: u16 = 1 << 4;

/// The control: the graphics processor reads the FIFO.
pub const CR_READ: u16 = 1 << 0;
/// The control: reading stops at the break address.
pub const CR_BREAK: u16 = 1 << 1;
/// The control: an overflow interrupts.
pub const CR_OVERFLOW_INTERRUPT: u16 = 1 << 2;
/// The control: an underflow interrupts.
pub const CR_UNDERFLOW_INTERRUPT: u16 = 1 << 3;
/// The control: the FIFO the processor writes is the one the graphics processor reads.
pub const CR_LINK: u16 = 1 << 4;
/// The control: the break interrupts.
pub const CR_BREAK_INTERRUPT: u16 = 1 << 5;

/// The pixel engine's interrupt register.
pub const PE_INTERRUPT: u32 = PE + 0x0a;
/// The token of the pixel engine's token interrupt.
pub const PE_TOKEN: u32 = PE + 0x0e;

/// The pixel engine's interrupts: a token may interrupt.
pub const PE_TOKEN_ENABLE: u16 = 1 << 0;
/// The pixel engine's interrupts: the finish may interrupt.
pub const PE_FINISH_ENABLE: u16 = 1 << 1;
/// The pixel engine's interrupts: a token was met. A write of one acknowledges it.
pub const PE_TOKEN_MET: u16 = 1 << 2;
/// The pixel engine's interrupts: the draw-done command was met. A write of one acknowledges
/// it.
pub const PE_FINISHED: u16 = 1 << 3;

/// Writes an address of the FIFO to a pair of the command processor's registers.
fn write_address(bus: &mut impl Bus, register: u32, address: u32) {
    bus.write16(register, address as u16);
    bus.write16(register + 2, (address >> 16) as u16);
}

/// Gives the graphics processor the `bytes` of main memory at the physical address `base` as
/// its FIFO, empty, and lets it read what the processor writes. Both are multiples of 32.
pub fn attach_fifo(bus: &mut impl Bus, base: u32, bytes: u32) {
    bus.write16(CR, 0);
    bus.write16(CLEAR, 3);
    bus.write32(pi::FIFO_BASE, base);
    bus.write32(pi::FIFO_END, base + bytes - 4);
    bus.write32(pi::FIFO_WRITE, base);
    write_address(bus, FIFO_BASE, base);
    write_address(bus, FIFO_END, base + bytes - 4);
    write_address(bus, FIFO_HIGH, bytes - 0x4000);
    write_address(bus, FIFO_LOW, bytes / 2);
    write_address(bus, FIFO_DISTANCE, 0);
    write_address(bus, FIFO_WRITE, base);
    write_address(bus, FIFO_READ, base);
    bus.write16(CR, CR_READ | CR_LINK);
}

/// Whether the graphics processor has read and run everything written to the FIFO.
pub fn idle(bus: &mut impl Bus) -> bool {
    bus.read16(SR) & (SR_READ_IDLE | SR_COMMAND_IDLE) == SR_READ_IDLE | SR_COMMAND_IDLE
}

/// Whether the draw-done command was met; when it was, it is acknowledged.
pub fn take_finish(bus: &mut impl Bus) -> bool {
    let value = bus.read16(PE_INTERRUPT);
    if value & PE_FINISHED == 0 {
        return false;
    }
    bus.write16(PE_INTERRUPT, value & (PE_TOKEN_ENABLE | PE_FINISH_ENABLE) | PE_FINISHED);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w16, w32};

    #[test]
    fn a_fifo_is_given_to_both_ends_and_then_read() {
        let mut bus = Fake::new();
        attach_fifo(&mut bus, 0x0012_0000, 0x1_0000);
        let writes = bus.writes();
        assert_eq!(
            writes[..5],
            [
                w16(0x0c00_0002, 0),
                w16(0x0c00_0004, 3),
                w32(0x0c00_300c, 0x0012_0000),
                w32(0x0c00_3010, 0x0012_fffc),
                w32(0x0c00_3014, 0x0012_0000),
            ]
        );
        assert_eq!(writes[5..9], [w16(0x0c00_0020, 0), w16(0x0c00_0022, 0x12), w16(0x0c00_0024, 0xfffc), w16(0x0c00_0026, 0x12)]);
        assert_eq!(writes[9..13], [w16(0x0c00_0028, 0xc000), w16(0x0c00_002a, 0), w16(0x0c00_002c, 0x8000), w16(0x0c00_002e, 0)]);
        assert_eq!(writes[17..], [w16(0x0c00_0038, 0), w16(0x0c00_003a, 0x12), w16(0x0c00_0002, 0x11)]);
    }

    #[test]
    fn the_two_ends_say_when_they_are_done() {
        let mut bus = Fake::new();
        assert!(!idle(&mut bus));
        bus.set16(SR, 0x0c);
        assert!(idle(&mut bus));
        assert!(!take_finish(&mut bus));
        bus.set16(PE_INTERRUPT, 0x0e);
        bus.clear_log();
        assert!(take_finish(&mut bus));
        assert!(bus.wrote(&[w16(0x0c00_100a, 0x0a)]), "the token's flag is not acknowledged with it");
    }
}
