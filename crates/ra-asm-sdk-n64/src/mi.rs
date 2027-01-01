//! The MIPS interface: the RCP's interrupt controller. Each device has one line. A line that is
//! raised and let through by the mask pulls the processor's interrupt pin (see
//! [`crate::cop0::Cause::RCP`]). A line is lowered at its own device, not here, except the RDP's.

use crate::bus::Bus;
use crate::map::MI;

/// The mode register: the boot code's settings, and where the RDP's interrupt is cleared.
pub const MODE: u32 = MI;
/// The RCP's version, read only.
pub const VERSION: u32 = MI + 0x04;
/// The lines that are raised, read only.
pub const INTERRUPT: u32 = MI + 0x08;
/// The mask: read as the lines let through, written as [`mask_set`] and [`mask_clear`] bits.
pub const MASK: u32 = MI + 0x0c;

/// What the version register reads on a retail console.
pub const VERSION_RETAIL: u32 = 0x0202_0102;

flags! {
    /// The interrupt lines, as the interrupt register and a read of the mask hold them.
    Interrupts: u32 {
        /// The RSP: a task broke off or asked for it.
        SP = 1 << 0;
        /// The serial interface: a transfer with the PIF ended.
        SI = 1 << 1;
        /// The audio interface: a buffer started to play.
        AI = 1 << 2;
        /// The video interface: the beam reached the line asked for.
        VI = 1 << 3;
        /// The peripheral interface: a transfer with the cartridge ended.
        PI = 1 << 4;
        /// The RDP: a full sync was reached.
        DP = 1 << 5;
        /// All six lines.
        ALL = 0x3f;
    }
}

flags! {
    /// What a read of the mode register holds.
    Mode: u32 {
        /// The length of the next repeated write, less one: seven bits.
        INIT_LENGTH = 0x7f;
        /// Writes to RDRAM repeat, which the boot code uses.
        INIT = 1 << 7;
        /// The test mode of the expansion bus.
        EBUS_TEST = 1 << 8;
        /// RDRAM's own registers are reached instead of its memory.
        RDRAM_REGISTERS = 1 << 9;
    }
}

flags! {
    /// What a write of the mode register does, a bit each.
    ModeWrite: u32 {
        /// Leaves the repeated-write mode.
        CLEAR_INIT = 1 << 7;
        /// Enters the repeated-write mode.
        SET_INIT = 1 << 8;
        /// Leaves the expansion bus's test mode.
        CLEAR_EBUS_TEST = 1 << 9;
        /// Enters the expansion bus's test mode.
        SET_EBUS_TEST = 1 << 10;
        /// Lowers the RDP's interrupt line.
        CLEAR_DP_INTERRUPT = 1 << 11;
        /// Goes back to RDRAM's memory.
        CLEAR_RDRAM_REGISTERS = 1 << 12;
        /// Reaches RDRAM's own registers.
        SET_RDRAM_REGISTERS = 1 << 13;
    }
}

/// The word that, written to the mask, lets `lines` through. Each line has two bits there: the
/// lower clears its mask, the upper sets it.
pub const fn mask_set(lines: Interrupts) -> u32 {
    spread(lines.0) << 1
}

/// The word that, written to the mask, holds `lines` back.
pub const fn mask_clear(lines: Interrupts) -> u32 {
    spread(lines.0)
}

/// Moves bit `n` of the six lines to bit `2n`.
const fn spread(lines: u32) -> u32 {
    let (mut word, mut line) = (0, 0);
    while line < 6 {
        word |= ((lines >> line) & 1) << (2 * line);
        line += 1;
    }
    word
}

/// The lines that are raised.
pub fn raised(bus: &mut impl Bus) -> Interrupts {
    Interrupts(bus.read(INTERRUPT) & Interrupts::ALL.0)
}

/// The lines the mask lets through.
pub fn enabled(bus: &mut impl Bus) -> Interrupts {
    Interrupts(bus.read(MASK) & Interrupts::ALL.0)
}

/// Lets `lines` through the mask; the others stay as they are.
pub fn enable(bus: &mut impl Bus, lines: Interrupts) {
    bus.write(MASK, mask_set(lines));
}

/// Holds `lines` back; the others stay as they are.
pub fn disable(bus: &mut impl Bus, lines: Interrupts) {
    bus.write(MASK, mask_clear(lines));
}

/// Lowers the RDP's line, the one line that is lowered here.
pub fn clear_dp(bus: &mut impl Bus) {
    bus.write(MODE, ModeWrite::CLEAR_DP_INTERRUPT.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_line_s_mask_is_cleared_by_one_bit_and_set_by_the_next() {
        assert_eq!(mask_clear(Interrupts::SP), 0x001);
        assert_eq!(mask_set(Interrupts::SP), 0x002);
        assert_eq!(mask_set(Interrupts::VI), 0x080);
        assert_eq!(mask_set(Interrupts::DP), 0x800);
        assert_eq!(mask_set(Interrupts::ALL), 0xaaa);
        assert_eq!(mask_clear(Interrupts::ALL), 0x555);
    }

    #[test]
    fn the_mask_and_the_rdp_s_line_are_written_at_their_registers() {
        let mut bus = Fake::new();
        enable(&mut bus, Interrupts::VI | Interrupts::SI);
        disable(&mut bus, Interrupts::PI);
        clear_dp(&mut bus);
        assert!(bus.wrote(&[(0x0430_000c, 0x088), (0x0430_000c, 0x100), (0x0430_0000, 0x800)]));
        bus.set(INTERRUPT, 0x28);
        assert_eq!(raised(&mut bus), Interrupts::VI | Interrupts::DP);
    }
}
