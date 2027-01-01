//! The Emotion Engine's four timers. Each counts sixteen bits of the bus clock, of a sixteenth or
//! a 256th of it, or of the lines of the picture; it can interrupt when it reaches its compare
//! register and when it overflows.

use crate::bus::Bus;

/// How many timers there are.
pub const TIMERS: u32 = 4;
/// The count, from a timer's base.
pub const COUNT: u32 = 0x00;
/// The mode, from a timer's base.
pub const MODE: u32 = 0x10;
/// The compare register, from a timer's base.
pub const COMP: u32 = 0x20;
/// The hold register, from a timer's base. The repository's machine keeps one for all four
/// timers; that the last two lack it on the hardware is unchecked.
pub const HOLD: u32 = 0x30;

/// The bits of a timer's mode. The gate's four fields (bits 2 to 5) are unchecked: the
/// repository's machine keeps them and does nothing with them.
pub mod mode {
    /// Counts the bus clock.
    pub const CLOCK_BUS: u32 = 0;
    /// Counts a sixteenth of the bus clock.
    pub const CLOCK_BUS_16: u32 = 1;
    /// Counts a 256th of the bus clock.
    pub const CLOCK_BUS_256: u32 = 2;
    /// Counts the lines of the picture.
    pub const CLOCK_LINE: u32 = 3;
    /// The gate is used.
    pub const GATE: u32 = 1 << 2;
    /// The gate is the vertical blank; clear, the horizontal one.
    pub const GATE_VBLANK: u32 = 1 << 3;
    /// How the gate acts, two bits from here.
    pub const GATE_MODE_SHIFT: u32 = 4;
    /// The count goes back to zero when it reaches the compare register.
    pub const ZERO_RETURN: u32 = 1 << 6;
    /// The timer counts.
    pub const ENABLE: u32 = 1 << 7;
    /// Reaching the compare register interrupts.
    pub const COMPARE_INTERRUPT: u32 = 1 << 8;
    /// An overflow interrupts.
    pub const OVERFLOW_INTERRUPT: u32 = 1 << 9;
    /// The compare register was reached; a one written clears it.
    pub const COMPARE_FLAG: u32 = 1 << 10;
    /// The count overflowed; a one written clears it.
    pub const OVERFLOW_FLAG: u32 = 1 << 11;
}

/// The bus clock's cycles in a line of the picture, as the repository's machine counts them.
pub const LINE_CYCLES: u32 = 9_370;

/// The address of timer `n`'s first register.
pub const fn base(n: u32) -> u32 {
    0x1000_0000 + 0x800 * n
}

/// Starts timer `n` from zero with `mode`, to which the enable bit is added. Both flags are
/// cleared.
pub fn start(bus: &mut impl Bus, n: u32, mode: u32) {
    bus.write32(base(n) + MODE, mode::COMPARE_FLAG | mode::OVERFLOW_FLAG);
    bus.write32(base(n) + COUNT, 0);
    bus.write32(base(n) + MODE, mode | mode::ENABLE | mode::COMPARE_FLAG | mode::OVERFLOW_FLAG);
}

/// Stops timer `n` where it is.
pub fn stop(bus: &mut impl Bus, n: u32) {
    let mode = bus.read32(base(n) + MODE);
    bus.write32(base(n) + MODE, mode & !(mode::ENABLE | mode::COMPARE_FLAG | mode::OVERFLOW_FLAG));
}

/// Timer `n`'s count.
pub fn count(bus: &mut impl Bus, n: u32) -> u16 {
    bus.read32(base(n) + COUNT) as u16
}

/// Sets what timer `n` counts up to.
pub fn set_compare(bus: &mut impl Bus, n: u32, value: u16) {
    bus.write32(base(n) + COMP, u32::from(value));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_timer_starts_from_zero_with_its_flags_clear() {
        let mut bus = Fake::new();
        start(&mut bus, 1, mode::CLOCK_LINE);
        assert!(bus.wrote(&[(0x1000_0810, 32, 0xc00), (0x1000_0800, 32, 0), (0x1000_0810, 32, 0xc83)]));
        bus.set(0x1000_0800, 32, 0x1_2345);
        assert_eq!(count(&mut bus, 1), 0x2345);
        set_compare(&mut bus, 3, 100);
        assert_eq!(bus.get(0x1000_1820, 32), 100);
    }

    #[test]
    fn a_stop_leaves_the_flags_alone() {
        let mut bus = Fake::new();
        bus.set(base(0) + MODE, 32, 0xc83);
        stop(&mut bus, 0);
        assert_eq!(bus.get(base(0) + MODE, 32), 3);
    }
}
