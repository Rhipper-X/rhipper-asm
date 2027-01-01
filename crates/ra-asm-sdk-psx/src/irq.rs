//! The interrupt controller: one line a device, a status register that latches each line as it
//! rises and a mask that lets lines through. A line that is latched and let through pulls the
//! processor's interrupt pin (see [`crate::cop0::Cause::HARDWARE`]).

use crate::bus::Bus;
use crate::map::IRQ;

/// The status: the lines that rose. A write keeps the lines whose bit is one and lowers the
/// others, so a line is acknowledged by writing every bit but its own.
pub const STATUS: u32 = IRQ;
/// The mask: the lines let through.
pub const MASK: u32 = IRQ + 0x04;

flags! {
    /// The interrupt lines, as the status and the mask hold them.
    Interrupts: u32 {
        /// The vertical blank started.
        VBLANK = 1 << 0;
        /// The GPU: a drawing command asked for it.
        GPU = 1 << 1;
        /// The CD-ROM controller: an answer is ready.
        CDROM = 1 << 2;
        /// The DMA: a channel's transfer ended.
        DMA = 1 << 3;
        /// Root counter 0.
        TIMER0 = 1 << 4;
        /// Root counter 1.
        TIMER1 = 1 << 5;
        /// Root counter 2.
        TIMER2 = 1 << 6;
        /// The controller port: a device acknowledged a byte.
        CONTROLLER = 1 << 7;
        /// The serial port.
        SIO = 1 << 8;
        /// The sound unit: a voice or a transfer reached the watched address.
        SPU = 1 << 9;
        /// The light pen's line on the controller port.
        LIGHTPEN = 1 << 10;
        /// All eleven lines.
        ALL = 0x7ff;
    }
}

/// The line of root counter `n`.
pub const fn timer(n: u32) -> Interrupts {
    Interrupts(Interrupts::TIMER0.0 << n)
}

/// The lines that rose and were not acknowledged.
pub fn raised(bus: &mut impl Bus) -> Interrupts {
    Interrupts(bus.read32(STATUS) & Interrupts::ALL.0)
}

/// Lowers `lines`; the others stay as they are.
pub fn acknowledge(bus: &mut impl Bus, lines: Interrupts) {
    bus.write32(STATUS, !lines.0);
}

/// The lines the mask lets through.
pub fn enabled(bus: &mut impl Bus) -> Interrupts {
    Interrupts(bus.read32(MASK) & Interrupts::ALL.0)
}

/// Sets the mask to exactly `lines`.
pub fn set_mask(bus: &mut impl Bus, lines: Interrupts) {
    bus.write32(MASK, lines.0);
}

/// Lets `lines` through as well.
pub fn enable(bus: &mut impl Bus, lines: Interrupts) {
    let mask = enabled(bus);
    set_mask(bus, mask | lines);
}

/// Holds `lines` back.
pub fn disable(bus: &mut impl Bus, lines: Interrupts) {
    let mask = enabled(bus);
    set_mask(bus, mask.without(lines));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_line_is_acknowledged_by_writing_the_other_bits() {
        let mut bus = Fake::new();
        bus.set(STATUS, 0x05);
        assert_eq!(raised(&mut bus), Interrupts::VBLANK | Interrupts::CDROM);
        acknowledge(&mut bus, Interrupts::VBLANK);
        enable(&mut bus, timer(2));
        disable(&mut bus, timer(2));
        assert!(bus.wrote(&[(0x1f80_1070, 0xffff_fffe), (0x1f80_1074, 0x40), (0x1f80_1074, 0)]));
    }
}
