//! The three root counters: sixteen-bit counters that each count the processor's clock or a
//! clock of the video's, up to a target or to `ffff`, and can raise an interrupt there. The
//! first two can pause or reset with a blank of the picture.

use crate::bus::Bus;
use crate::map::TIMERS;

/// How many root counters there are.
pub const COUNT: u32 = 3;

/// Counter `n`'s value.
pub const fn value(n: u32) -> u32 {
    TIMERS + n * 0x10
}

/// Counter `n`'s mode. A write resets the counter to zero.
pub const fn mode(n: u32) -> u32 {
    TIMERS + n * 0x10 + 0x04
}

/// Counter `n`'s target.
pub const fn target(n: u32) -> u32 {
    TIMERS + n * 0x10 + 0x08
}

flags! {
    /// A counter's mode.
    Mode: u32 {
        /// The counter synchronizes with its blank, as [`Mode::SYNC`] says: counter 0 with the
        /// horizontal, counter 1 with the vertical. On counter 2, modes 0 and 3 stop it.
        SYNC_ENABLE = 1 << 0;
        /// The synchronization: two bits. 0 pauses in the blank, 1 resets at its start, 2 resets
        /// at its start and pauses outside it, 3 waits for one blank and then runs free.
        SYNC = 3 << 1;
        /// The counter goes back to zero after its target; clear, after `ffff`.
        RESET_AT_TARGET = 1 << 3;
        /// The interrupt is asked for at the target.
        IRQ_AT_TARGET = 1 << 4;
        /// The interrupt is asked for at `ffff`.
        IRQ_AT_OVERFLOW = 1 << 5;
        /// The interrupt is asked for each time; clear, once until the mode is written again.
        IRQ_REPEAT = 1 << 6;
        /// Each request inverts [`Mode::NO_REQUEST`]; clear, a request is a short pulse.
        IRQ_TOGGLE = 1 << 7;
        /// The clock: two bits, see the `*_CLOCK` values.
        CLOCK = 3 << 8;
        /// Counter 0 counts the dots of the picture; clear, the processor's clock.
        DOT_CLOCK = 1 << 8;
        /// Counter 1 counts scanlines; clear, the processor's clock.
        LINE_CLOCK = 1 << 8;
        /// Counter 2 counts an eighth of the processor's clock; clear, all of it.
        EIGHTH_CLOCK = 2 << 8;
        /// No interrupt is requested: zero while one is. A write of the mode sets it.
        NO_REQUEST = 1 << 10;
        /// The counter reached its target since the mode was last read.
        REACHED_TARGET = 1 << 11;
        /// The counter reached `ffff` since the mode was last read.
        REACHED_OVERFLOW = 1 << 12;
    }
}

/// The bits of a mode that say `sync`, one of the four synchronizations.
pub const fn sync(sync: u32) -> Mode {
    Mode((sync & 3) << 1)
}

/// Sets counter `n`'s target and then its mode, which starts it from zero.
pub fn set(bus: &mut impl Bus, n: u32, how: Mode, to: u16) {
    bus.write32(target(n), u32::from(to));
    bus.write32(mode(n), how.0);
}

/// Counter `n`'s value now.
pub fn read(bus: &mut impl Bus, n: u32) -> u16 {
    bus.read32(value(n)) as u16
}

/// Counter `n`'s mode, whose two reached flags this read clears.
pub fn status(bus: &mut impl Bus, n: u32) -> Mode {
    Mode(bus.read32(mode(n)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_counter_is_set_by_its_target_and_then_its_mode() {
        let mut bus = Fake::new();
        set(&mut bus, 2, Mode::EIGHTH_CLOCK | Mode::RESET_AT_TARGET | Mode::IRQ_AT_TARGET | Mode::IRQ_REPEAT, 100);
        assert!(bus.wrote(&[(0x1f80_1128, 100), (0x1f80_1124, 0x0258)]));
        bus.set(value(1), 0x1_0007);
        assert_eq!(read(&mut bus, 1), 7);
        assert_eq!(sync(3).0, 6);
    }
}
