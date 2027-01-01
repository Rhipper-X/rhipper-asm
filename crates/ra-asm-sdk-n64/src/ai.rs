//! The audio interface. It plays buffers of RDRAM: sixteen-bit samples, left then right, big
//! endian. It holds the buffer that plays and one more, and raises its interrupt as each starts.
//! The sample rate is the video clock divided by the rate register plus one.

use crate::bus::Bus;
use crate::map::AI;

/// The address in RDRAM of the next buffer.
pub const ADDRESS: u32 = AI;
/// The length of the next buffer in bytes; a write hands the buffer over. Read as what is left
/// of the buffer that plays.
pub const LENGTH: u32 = AI + 0x04;
/// The control register: whether buffers are fetched at all.
pub const CONTROL: u32 = AI + 0x08;
/// The status; any write lowers the interrupt.
pub const STATUS: u32 = AI + 0x0c;
/// The divider of the video clock that gives the sample rate, less one.
pub const DAC_RATE: u32 = AI + 0x10;
/// The divider of the bit clock, less one.
pub const BIT_RATE: u32 = AI + 0x14;

/// The bits of an address the address register keeps.
pub const ADDRESS_MASK: u32 = 0x00ff_ffff;
/// The bits of the length register: whole frames of eight bytes, up to 256 KiB.
pub const LENGTH_MASK: u32 = 0x0003_fff8;
/// The bits of the rate register.
pub const DAC_RATE_MASK: u32 = 0x3fff;
/// The bits of the bit-rate register.
pub const BIT_RATE_MASK: u32 = 0xf;
/// The control register's one bit: buffers are fetched.
pub const CONTROL_ENABLE: u32 = 1;

flags! {
    /// The status register.
    Status: u32 {
        /// Two buffers are held: no more can be handed over.
        FULL = 1 << 31;
        /// A buffer plays.
        BUSY = 1 << 30;
        /// Buffers are fetched: the control register's bit.
        ENABLED = 1 << 25;
        /// The same as [`Self::FULL`], in the low bit.
        FULL_LOW = 1 << 0;
    }
}

/// The rate register's value for `hertz` samples a second on a console whose video clock is
/// `clock`, rounded to the nearest divider.
pub const fn dac_rate(clock: u32, hertz: u32) -> u32 {
    ((clock + hertz / 2) / hertz).saturating_sub(1) & DAC_RATE_MASK
}

/// The sample rate a rate register's value gives.
pub const fn sample_rate(clock: u32, dac_rate: u32) -> u32 {
    clock / (dac_rate + 1)
}

/// The bit-rate register's value that goes with a rate register's: a sixty-sixth of the
/// divider, sixteen at the most, less one.
pub const fn bit_rate(dac_rate: u32) -> u32 {
    let divider = (dac_rate + 1) / 66;
    let divider = if divider > 16 { 16 } else { divider };
    divider.saturating_sub(1)
}

/// Sets the sample rate and lets the interface fetch buffers. Gives the rate that is really
/// played.
pub fn start(bus: &mut impl Bus, clock: u32, hertz: u32) -> u32 {
    let rate = dac_rate(clock, hertz);
    bus.write(DAC_RATE, rate);
    bus.write(BIT_RATE, bit_rate(rate));
    bus.write(CONTROL, CONTROL_ENABLE);
    sample_rate(clock, rate)
}

/// The status.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read(STATUS))
}

/// Hands over the `length` bytes at `address`, a physical address in RDRAM, unless the
/// interface already holds two buffers. Says whether it took them.
pub fn queue(bus: &mut impl Bus, address: u32, length: u32) -> bool {
    if status(bus).contains(Status::FULL) {
        return false;
    }
    bus.write(ADDRESS, address & ADDRESS_MASK);
    bus.write(LENGTH, length & LENGTH_MASK);
    true
}

/// Lowers the interface's interrupt line.
pub fn acknowledge(bus: &mut impl Bus) {
    bus.write(STATUS, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;
    use crate::vi::NTSC;

    #[test]
    fn the_rate_is_the_video_clock_divided() {
        assert_eq!(dac_rate(NTSC.clock, 44_100), 1103);
        assert_eq!(sample_rate(NTSC.clock, 1103), 44_095);
        assert_eq!(bit_rate(1103), 15);
        assert_eq!(bit_rate(dac_rate(NTSC.clock, 96_000)), 6);
        assert_eq!(bit_rate(0), 0);
    }

    #[test]
    fn starting_writes_the_two_dividers_and_the_enable() {
        let mut bus = Fake::new();
        assert_eq!(start(&mut bus, NTSC.clock, 44_100), 44_095);
        assert!(bus.wrote(&[(0x0450_0010, 1103), (0x0450_0014, 15), (0x0450_0008, 1)]));
    }

    #[test]
    fn a_buffer_is_handed_over_unless_two_are_held() {
        let mut bus = Fake::new();
        assert!(queue(&mut bus, 0x8012_3400, 0x1000));
        assert!(bus.wrote(&[(0x0450_0000, 0x0012_3400), (0x0450_0004, 0x1000)]));
        bus.clear_log();
        bus.set(STATUS, 0x8000_0001);
        assert!(!queue(&mut bus, 0x0012_3400, 0x1000));
        acknowledge(&mut bus);
        assert!(bus.wrote(&[(0x0450_000c, 0)]));
    }
}
