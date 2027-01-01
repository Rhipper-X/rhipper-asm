//! The Emotion Engine's interrupt controller: fifteen lines, a status and a mask.
//!
//! A one written to the status takes a line's interrupt back. A one written to the mask turns
//! that line's mask over, so a program that wants a line on writes the bit only when it reads it
//! off. Under the kernel a program leaves both to the kernel's calls.

use crate::bus::Bus;

/// The status: the lines that asked.
pub const I_STAT: u32 = 0x1000_f000;
/// The mask: the lines that interrupt the processor.
pub const I_MASK: u32 = 0x1000_f010;
/// Every line there is.
pub const ALL: u32 = 0x7fff;

/// The lines by their number, which is what the kernel's calls take. The names of the lines the
/// repository's machine does not raise (5 to 7, 13 and 14) are unchecked.
pub mod line {
    /// The Graphics Synthesizer.
    pub const GS: u32 = 0;
    /// The I/O processor.
    pub const SBUS: u32 = 1;
    /// The start of the vertical blank.
    pub const VBLANK_START: u32 = 2;
    /// The end of the vertical blank.
    pub const VBLANK_END: u32 = 3;
    /// The first vector unit's interface.
    pub const VIF0: u32 = 4;
    /// The second vector unit's interface.
    pub const VIF1: u32 = 5;
    /// The first vector unit.
    pub const VU0: u32 = 6;
    /// The second vector unit.
    pub const VU1: u32 = 7;
    /// The image unit.
    pub const IPU: u32 = 8;
    /// The first timer; the other three follow it.
    pub const TIMER0: u32 = 9;
    /// The second timer.
    pub const TIMER1: u32 = 10;
    /// The third timer.
    pub const TIMER2: u32 = 11;
    /// The fourth timer.
    pub const TIMER3: u32 = 12;
    /// The SIF's FIFO.
    pub const SFIFO: u32 = 13;
    /// The first vector unit's watchdog.
    pub const VU0_WATCHDOG: u32 = 14;
}

/// The bit of a line in the two registers.
pub const fn bit(line: u32) -> u32 {
    1 << line
}

/// The lines that asked and are not masked.
pub fn pending(bus: &mut impl Bus) -> u32 {
    bus.read32(I_STAT) & bus.read32(I_MASK)
}

/// Takes back the interrupts of the lines whose bits are set in `lines`.
pub fn acknowledge(bus: &mut impl Bus, lines: u32) {
    bus.write32(I_STAT, lines & ALL);
}

/// Lets the lines whose bits are set in `lines` interrupt; the others stay as they are.
pub fn enable(bus: &mut impl Bus, lines: u32) {
    let off = lines & ALL & !bus.read32(I_MASK);
    if off != 0 {
        bus.write32(I_MASK, off);
    }
}

/// Stops the lines whose bits are set in `lines` from interrupting.
pub fn disable(bus: &mut impl Bus, lines: u32) {
    let on = lines & bus.read32(I_MASK);
    if on != 0 {
        bus.write32(I_MASK, on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_mask_is_turned_over_only_where_it_must_change() {
        let mut bus = Fake::new();
        bus.set(I_MASK, 32, u128::from(bit(line::GS)));
        enable(&mut bus, bit(line::GS) | bit(line::VBLANK_START));
        assert!(bus.wrote(&[(I_MASK, 32, 4)]));
        bus.clear_log();
        bus.set(I_MASK, 32, 5);
        enable(&mut bus, 5);
        disable(&mut bus, bit(line::VBLANK_START) | bit(line::IPU));
        assert!(bus.wrote(&[(I_MASK, 32, 4)]));
    }

    #[test]
    fn what_is_pending_asked_and_is_not_masked() {
        let mut bus = Fake::new();
        bus.set(I_STAT, 32, 0b1100);
        bus.set(I_MASK, 32, 0b0110);
        assert_eq!(pending(&mut bus), 0b0100);
        acknowledge(&mut bus, 0b0100);
        assert_eq!(bus.writes().last(), Some((I_STAT, 32, 4)));
    }
}
