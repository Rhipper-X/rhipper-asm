//! The registers inside each SH-2 (an SH7604): the serial port, the free-running timer, the
//! interrupt controller, the divider, the DMA controller and the cache register. Both
//! processors have the same set at the same addresses; each sees its own.
//!
//! The second processor, the slave, is held in reset until the system manager is told to let it
//! go ([`crate::smpc::command`] with [`crate::smpc::SLAVE_ON`]). It then starts like the
//! master, from the reset vector of the boot ROM. What the boot ROM has it do from there is the
//! ROM's own business and is not described here. The two processors call each other through
//! their timers' input captures: [`call_slave`] and [`call_master`].

use crate::bus::Bus;
use crate::map;

/// Raises the input capture of the slave's free-running timer. Call it from the master.
pub fn call_slave(bus: &mut impl Bus) {
    bus.write16(map::SLAVE_CAPTURE, 0xffff);
}

/// Raises the input capture of the master's free-running timer. Call it from the slave.
pub fn call_master(bus: &mut impl Bus) {
    bus.write16(map::MASTER_CAPTURE, 0xffff);
}

/// The serial port. Every register is a byte.
pub mod sci {
    use crate::bus::{Bus, Stuck, wait8};

    /// The mode register.
    pub const SMR: u32 = 0xffff_fe00;
    /// The bit-rate register.
    pub const BRR: u32 = 0xffff_fe01;
    /// The control register.
    pub const SCR: u32 = 0xffff_fe02;
    /// The byte to send.
    pub const TDR: u32 = 0xffff_fe03;
    /// The status register.
    pub const SSR: u32 = 0xffff_fe04;
    /// The byte received.
    pub const RDR: u32 = 0xffff_fe05;

    /// The mode register: clocked, not asynchronous.
    pub const SMR_CLOCKED: u8 = 1 << 7;
    /// The mode register: seven data bits, not eight.
    pub const SMR_SEVEN_BITS: u8 = 1 << 6;
    /// The mode register: a parity bit.
    pub const SMR_PARITY: u8 = 1 << 5;
    /// The mode register: the parity is odd.
    pub const SMR_ODD: u8 = 1 << 4;
    /// The mode register: two stop bits.
    pub const SMR_TWO_STOP: u8 = 1 << 3;
    /// The mode register: the mask of the clock's divider, 1, 4, 16 or 64.
    pub const SMR_CLOCK: u8 = 3;

    /// The control register: the interrupt when the send register empties.
    pub const SCR_TIE: u8 = 1 << 7;
    /// The control register: the interrupts when a byte or an error arrives.
    pub const SCR_RIE: u8 = 1 << 6;
    /// The control register: sending is on.
    pub const SCR_TE: u8 = 1 << 5;
    /// The control register: receiving is on.
    pub const SCR_RE: u8 = 1 << 4;
    /// The control register: the interrupt when the last bit has gone.
    pub const SCR_TEIE: u8 = 1 << 2;

    /// The status: the send register is empty.
    pub const SSR_TDRE: u8 = 1 << 7;
    /// The status: a byte has arrived.
    pub const SSR_RDRF: u8 = 1 << 6;
    /// The status: a byte arrived before the last was read.
    pub const SSR_ORER: u8 = 1 << 5;
    /// The status: a framing error.
    pub const SSR_FER: u8 = 1 << 4;
    /// The status: a parity error.
    pub const SSR_PER: u8 = 1 << 3;
    /// The status: the last bit has gone.
    pub const SSR_TEND: u8 = 1 << 2;

    /// The bit-rate register's value for `baud` bits a second in asynchronous mode with the
    /// clock undivided: `clock / (32 * baud) - 1`, rounded to the nearest.
    pub const fn brr(clock: u32, baud: u32) -> u8 {
        ((clock + 16 * baud) / (32 * baud)).saturating_sub(1) as u8
    }

    /// Sets the port up: off, the mode and the rate, then sending and receiving on. The caller
    /// waits one bit's time before it sends.
    pub fn start(bus: &mut impl Bus, smr: u8, brr: u8) {
        bus.write8(SCR, 0);
        bus.write8(SMR, smr);
        bus.write8(BRR, brr);
        bus.write8(SCR, SCR_TE | SCR_RE);
    }

    /// Sends a byte once the send register is empty.
    pub fn send(bus: &mut impl Bus, byte: u8, limit: u32) -> Result<(), Stuck> {
        let status = wait8(bus, SSR, SSR_TDRE, SSR_TDRE, limit)?;
        bus.write8(TDR, byte);
        bus.write8(SSR, status & !SSR_TDRE);
        Ok(())
    }

    /// The byte that has arrived, if one has. An error is cleared and gives nothing.
    pub fn receive(bus: &mut impl Bus) -> Option<u8> {
        let status = bus.read8(SSR);
        if status & (SSR_ORER | SSR_FER | SSR_PER) != 0 {
            bus.write8(SSR, status & !(SSR_ORER | SSR_FER | SSR_PER));
            return None;
        }
        if status & SSR_RDRF == 0 {
            return None;
        }
        let byte = bus.read8(RDR);
        bus.write8(SSR, status & !SSR_RDRF);
        Some(byte)
    }
}

/// The free-running timer: a 16-bit counter of the system clock divided. Its 16-bit registers
/// are read and written a byte at a time, the high byte first.
pub mod frt {
    use crate::bus::Bus;

    /// The interrupt enables.
    pub const TIER: u32 = 0xffff_fe10;
    /// The control and status register.
    pub const FTCSR: u32 = 0xffff_fe11;
    /// The counter's high byte.
    pub const FRC_H: u32 = 0xffff_fe12;
    /// The counter's low byte.
    pub const FRC_L: u32 = 0xffff_fe13;
    /// The high byte of the output compare register the control register picks.
    pub const OCR_H: u32 = 0xffff_fe14;
    /// The low byte of the output compare register.
    pub const OCR_L: u32 = 0xffff_fe15;
    /// The control register.
    pub const TCR: u32 = 0xffff_fe16;
    /// The output compare control register.
    pub const TOCR: u32 = 0xffff_fe17;
    /// The input capture register's high byte.
    pub const FICR_H: u32 = 0xffff_fe18;
    /// The input capture register's low byte.
    pub const FICR_L: u32 = 0xffff_fe19;

    /// The enables: the input capture interrupt.
    pub const TIER_ICIE: u8 = 1 << 7;
    /// The enables: the interrupt of output compare A.
    pub const TIER_OCIAE: u8 = 1 << 3;
    /// The enables: the interrupt of output compare B.
    pub const TIER_OCIBE: u8 = 1 << 2;
    /// The enables: the overflow interrupt.
    pub const TIER_OVIE: u8 = 1 << 1;
    /// The enables: a bit that always reads one.
    pub const TIER_ONE: u8 = 1 << 0;

    /// The status: an input capture happened.
    pub const FTCSR_ICF: u8 = 1 << 7;
    /// The status: the counter matched output compare A.
    pub const FTCSR_OCFA: u8 = 1 << 3;
    /// The status: the counter matched output compare B.
    pub const FTCSR_OCFB: u8 = 1 << 2;
    /// The status: the counter overflowed.
    pub const FTCSR_OVF: u8 = 1 << 1;
    /// The control: the counter is cleared when it matches output compare A.
    pub const FTCSR_CCLRA: u8 = 1 << 0;

    /// The control register: the capture is on the rising edge.
    pub const TCR_IEDG: u8 = 1 << 7;
    /// The output compare control: the compare register's address is B's, not A's.
    pub const TOCR_OCRS: u8 = 1 << 4;

    /// What the counter counts: the system clock divided.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Divider {
        /// Every eighth cycle.
        By8 = 0,
        /// Every 32nd cycle.
        By32 = 1,
        /// Every 128th cycle.
        By128 = 2,
    }

    impl Divider {
        /// The cycles of the system clock for one count.
        pub const fn cycles(self) -> u32 {
            match self {
                Self::By8 => 8,
                Self::By32 => 32,
                Self::By128 => 128,
            }
        }
    }

    /// Starts the counter from zero with no interrupt enabled.
    pub fn start(bus: &mut impl Bus, divider: Divider) {
        bus.write8(TIER, TIER_ONE);
        bus.write8(TCR, divider as u8);
        bus.write8(FRC_H, 0);
        bus.write8(FRC_L, 0);
    }

    /// The counter now.
    pub fn count(bus: &mut impl Bus) -> u16 {
        let high = bus.read8(FRC_H);
        u16::from(high) << 8 | u16::from(bus.read8(FRC_L))
    }

    /// The counter at the last input capture.
    pub fn captured(bus: &mut impl Bus) -> u16 {
        let high = bus.read8(FICR_H);
        u16::from(high) << 8 | u16::from(bus.read8(FICR_L))
    }

    /// The status, with `flags` cleared after the read.
    pub fn take_status(bus: &mut impl Bus, flags: u8) -> u8 {
        let status = bus.read8(FTCSR);
        bus.write8(FTCSR, status & !flags);
        status
    }
}

/// The interrupt controller: the priorities and the vector numbers of the processor's own
/// modules. The console's devices interrupt through the system control unit instead.
pub mod intc {
    /// The priorities of the serial port and the free-running timer, 16 bits.
    pub const IPRB: u32 = 0xffff_fe60;
    /// The vectors of the serial port's receive error and receive interrupts, 16 bits.
    pub const VCRA: u32 = 0xffff_fe62;
    /// The vectors of the serial port's two send interrupts, 16 bits.
    pub const VCRB: u32 = 0xffff_fe64;
    /// The vectors of the timer's input capture and output compare, 16 bits.
    pub const VCRC: u32 = 0xffff_fe66;
    /// The vector of the timer's overflow, 16 bits.
    pub const VCRD: u32 = 0xffff_fe68;
    /// The control register, 16 bits.
    pub const ICR: u32 = 0xffff_fee0;
    /// The priorities of the divider, the DMA controller and the watchdog, 16 bits.
    pub const IPRA: u32 = 0xffff_fee2;
    /// The vectors of the watchdog and the bus controller, 16 bits.
    pub const VCRWDT: u32 = 0xffff_fee4;

    /// The control register: the level of the NMI pin, read only.
    pub const ICR_NMIL: u16 = 1 << 15;
    /// The control register: the NMI is on the rising edge.
    pub const ICR_NMIE: u16 = 1 << 8;
    /// The control register: an external interrupt brings its own vector.
    pub const ICR_VECMD: u16 = 1 << 0;

    /// The priority register A: the divider's, the DMA controller's and the watchdog's
    /// priorities, each 0 to 15.
    pub const fn ipra(divider: u16, dma: u16, watchdog: u16) -> u16 {
        (divider & 15) << 12 | (dma & 15) << 8 | (watchdog & 15) << 4
    }

    /// The priority register B: the serial port's and the timer's priorities, each 0 to 15.
    pub const fn iprb(serial: u16, timer: u16) -> u16 {
        (serial & 15) << 12 | (timer & 15) << 8
    }

    /// A vector register of two vector numbers, each 0 to 127: the first named in the
    /// register's description in the high byte.
    pub const fn vcr(high: u16, low: u16) -> u16 {
        (high & 0x7f) << 8 | (low & 0x7f)
    }
}

/// The divider: 32 bits by 32, or 64 by 32, signed, in 39 cycles.
pub mod divu {
    use crate::bus::Bus;

    /// The divisor.
    pub const DVSR: u32 = 0xffff_ff00;
    /// The 32-bit dividend; a write starts the division. Then the quotient.
    pub const DVDNT: u32 = 0xffff_ff04;
    /// The control register.
    pub const DVCR: u32 = 0xffff_ff08;
    /// The vector of the overflow interrupt.
    pub const VCRDIV: u32 = 0xffff_ff0c;
    /// The high half of the 64-bit dividend. Then the remainder.
    pub const DVDNTH: u32 = 0xffff_ff10;
    /// The low half of the 64-bit dividend; a write starts the division. Then the quotient.
    pub const DVDNTL: u32 = 0xffff_ff14;

    /// The control register: an overflow interrupts.
    pub const DVCR_OVFIE: u32 = 1 << 1;
    /// The control register: the division overflowed or was by zero.
    pub const DVCR_OVF: u32 = 1 << 0;

    /// Takes the overflow flag: whether it was set, cleared after.
    fn overflowed(bus: &mut impl Bus) -> bool {
        let control = bus.read32(DVCR);
        if control & DVCR_OVF == 0 {
            return false;
        }
        bus.write32(DVCR, control & !DVCR_OVF);
        true
    }

    /// Divides 32 bits by 32: the quotient and the remainder, or nothing when the divisor is
    /// zero or the quotient does not fit.
    pub fn divide(bus: &mut impl Bus, dividend: i32, divisor: i32) -> Option<(i32, i32)> {
        bus.write32(DVSR, divisor as u32);
        bus.write32(DVDNT, dividend as u32);
        if overflowed(bus) {
            return None;
        }
        let quotient = bus.read32(DVDNT) as i32;
        Some((quotient, bus.read32(DVDNTH) as i32))
    }

    /// Divides 64 bits by 32: the quotient and the remainder, or nothing when the divisor is
    /// zero or the quotient does not fit 32 bits.
    pub fn divide64(bus: &mut impl Bus, dividend: i64, divisor: i32) -> Option<(i32, i32)> {
        bus.write32(DVSR, divisor as u32);
        bus.write32(DVDNTH, (dividend >> 32) as u32);
        bus.write32(DVDNTL, dividend as u32);
        if overflowed(bus) {
            return None;
        }
        let quotient = bus.read32(DVDNTL) as i32;
        Some((quotient, bus.read32(DVDNTH) as i32))
    }
}

/// The DMA controller: two channels. Every register is 32 bits but the two request selects,
/// which are bytes.
pub mod dmac {
    use crate::bus::Bus;

    /// Channel 0's source address. Channel 1's registers are [`CHANNEL`] above channel 0's.
    pub const SAR0: u32 = 0xffff_ff80;
    /// Channel 0's destination address.
    pub const DAR0: u32 = 0xffff_ff84;
    /// Channel 0's count of transfers, 24 bits; zero is the most, 16 777 216.
    pub const TCR0: u32 = 0xffff_ff88;
    /// Channel 0's control register.
    pub const CHCR0: u32 = 0xffff_ff8c;
    /// From a register of channel 0 to the same of channel 1.
    pub const CHANNEL: u32 = 0x10;
    /// The vector of channel 0's interrupt.
    pub const VCRDMA0: u32 = 0xffff_ffa0;
    /// The vector of channel 1's interrupt.
    pub const VCRDMA1: u32 = 0xffff_ffa8;
    /// The operation register, for both channels.
    pub const DMAOR: u32 = 0xffff_ffb0;
    /// What requests channel 0's transfers when they are not requested by themselves, a byte:
    /// 0 the request pin, 1 the serial port's receive, 2 its send.
    pub const DRCR0: u32 = 0xffff_fe71;
    /// The same for channel 1.
    pub const DRCR1: u32 = 0xffff_fe72;

    /// The control register: the shift of how the destination address moves, two bits.
    pub const CHCR_DM: u32 = 14;
    /// The control register: the shift of how the source address moves, two bits.
    pub const CHCR_SM: u32 = 12;
    /// The control register: the shift of the size of a transfer, two bits.
    pub const CHCR_TS: u32 = 10;
    /// The control register: the transfers request themselves.
    pub const CHCR_AR: u32 = 1 << 9;
    /// The control register: the whole transfer runs at once, not a cycle at a time.
    pub const CHCR_TB: u32 = 1 << 4;
    /// The control register: the end interrupts.
    pub const CHCR_IE: u32 = 1 << 2;
    /// The control register: the count reached zero. Cleared by a write of zero after a read.
    pub const CHCR_TE: u32 = 1 << 1;
    /// The control register: the channel is on.
    pub const CHCR_DE: u32 = 1 << 0;

    /// The operation register: the channels take turns, not channel 0 first.
    pub const DMAOR_PR: u32 = 1 << 3;
    /// The operation register: an address error stopped the transfers.
    pub const DMAOR_AE: u32 = 1 << 2;
    /// The operation register: an NMI stopped the transfers.
    pub const DMAOR_NMIF: u32 = 1 << 1;
    /// The operation register: the controller is on.
    pub const DMAOR_DME: u32 = 1 << 0;

    /// How an address moves after each transfer.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Step {
        /// It stays.
        Fixed = 0,
        /// It goes up by the size of a transfer.
        Up = 1,
        /// It goes down by the size of a transfer.
        Down = 2,
    }

    /// The size of one transfer.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Unit {
        /// A byte.
        Byte = 0,
        /// 16 bits.
        Word = 1,
        /// 32 bits.
        Long = 2,
        /// Four words of 32 bits at once.
        Block = 3,
    }

    /// The control register of a transfer that requests itself and runs at once, the channel
    /// on.
    pub const fn chcr(destination: Step, source: Step, unit: Unit) -> u32 {
        (destination as u32) << CHCR_DM | (source as u32) << CHCR_SM | (unit as u32) << CHCR_TS | CHCR_AR | CHCR_TB | CHCR_DE
    }

    /// Starts `count` transfers from `source` to `destination` on `channel`, 0 or 1, with the
    /// control register `control`.
    pub fn start(bus: &mut impl Bus, channel: u32, source: u32, destination: u32, count: u32, control: u32) {
        let at = (channel & 1) * CHANNEL;
        bus.write32(CHCR0 + at, 0);
        bus.write32(SAR0 + at, source);
        bus.write32(DAR0 + at, destination);
        bus.write32(TCR0 + at, count & 0x00ff_ffff);
        bus.write32(CHCR0 + at, control);
        bus.write32(DMAOR, DMAOR_DME);
    }

    /// Whether `channel`'s count has reached zero.
    pub fn done(bus: &mut impl Bus, channel: u32) -> bool {
        bus.read32(CHCR0 + (channel & 1) * CHANNEL) & CHCR_TE != 0
    }
}

/// The cache register, a byte. The cache holds 4 KiB in four ways.
pub mod cache {
    use crate::bus::Bus;

    /// The cache control register.
    pub const CCR: u32 = 0xffff_fe92;

    /// The shift of the way an access to the cache's address array picks, two bits.
    pub const CCR_WAY: u8 = 6;
    /// Every line of the cache is dropped; the bit reads zero.
    pub const CCR_PURGE: u8 = 1 << 4;
    /// Only two of the four ways are cache; the other two are 2 KiB of memory.
    pub const CCR_TWO_WAY: u8 = 1 << 3;
    /// Data is not put in the cache.
    pub const CCR_NO_DATA: u8 = 1 << 2;
    /// Instructions are not put in the cache.
    pub const CCR_NO_INSTRUCTIONS: u8 = 1 << 1;
    /// The cache is on.
    pub const CCR_ENABLE: u8 = 1 << 0;

    /// Turns the cache off.
    pub fn disable(bus: &mut impl Bus) {
        bus.write8(CCR, 0);
    }

    /// Empties the cache and turns it on, all four ways, for instructions and data.
    pub fn enable(bus: &mut impl Bus) {
        bus.write8(CCR, 0);
        bus.write8(CCR, CCR_PURGE);
        bus.write8(CCR, CCR_ENABLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w8, w16, w32};

    #[test]
    fn the_processors_call_each_other_through_the_capture_addresses() {
        let mut bus = Fake::new();
        call_slave(&mut bus);
        call_master(&mut bus);
        assert!(bus.wrote(&[w16(0x0100_0000, 0xffff), w16(0x0180_0000, 0xffff)]));
    }

    #[test]
    fn the_serial_port_starts_sends_and_receives() {
        let mut bus = Fake::new();
        assert_eq!(sci::brr(26_874_100, 9600), 86);
        sci::start(&mut bus, 0, 86);
        assert!(bus.wrote(&[w8(0xffff_fe02, 0), w8(0xffff_fe00, 0), w8(0xffff_fe01, 86), w8(0xffff_fe02, 0x30)]));
        bus.clear_log();
        assert!(sci::send(&mut bus, b'a', 4).is_err(), "the send register is never empty");
        bus.set8(sci::SSR, 0x84);
        bus.clear_log();
        assert_eq!(sci::send(&mut bus, b'a', 4), Ok(()));
        assert!(bus.wrote(&[w8(0xffff_fe03, b'a'), w8(0xffff_fe04, 0x04)]));
        assert_eq!(sci::receive(&mut bus), None);
        bus.set8(sci::SSR, 0x40);
        bus.set8(sci::RDR, 0x5a);
        assert_eq!(sci::receive(&mut bus), Some(0x5a));
        assert_eq!(bus.get8(sci::SSR), 0);
        bus.set8(sci::SSR, 0x60);
        assert_eq!(sci::receive(&mut bus), None, "an overrun gives nothing");
        assert_eq!(bus.get8(sci::SSR), 0x40);
    }

    #[test]
    fn the_timer_starts_from_zero_and_is_read_high_byte_first() {
        let mut bus = Fake::new();
        frt::start(&mut bus, frt::Divider::By128);
        assert!(bus.wrote(&[w8(0xffff_fe10, 1), w8(0xffff_fe16, 2), w8(0xffff_fe12, 0), w8(0xffff_fe13, 0)]));
        bus.set16(frt::FRC_H, 0x1234);
        bus.clear_log();
        assert_eq!(frt::count(&mut bus), 0x1234);
        assert_eq!((bus.log()[0].address, bus.log()[1].address), (0xffff_fe12, 0xffff_fe13));
        bus.set16(frt::FICR_H, 0xbeef);
        assert_eq!(frt::captured(&mut bus), 0xbeef);
        bus.set8(frt::FTCSR, 0x82);
        assert_eq!(frt::take_status(&mut bus, frt::FTCSR_ICF), 0x82);
        assert_eq!(bus.get8(frt::FTCSR), 0x02);
        assert_eq!(frt::Divider::By8.cycles() * frt::Divider::By32.cycles(), 256);
    }

    #[test]
    fn the_priorities_and_vectors_pack_into_their_registers() {
        assert_eq!(intc::ipra(1, 2, 3), 0x1230);
        assert_eq!(intc::iprb(15, 14), 0xfe00);
        assert_eq!(intc::vcr(0x64, 0x65), 0x6465);
    }

    /// Plays the divider: a write of a dividend leaves a quotient and a remainder.
    fn divider(bus: &mut Fake, access: crate::fake::Access) {
        let divisor = i64::from(bus.get32(divu::DVSR) as i32);
        let dividend = match access.address {
            divu::DVDNT => i64::from(access.value as i32),
            divu::DVDNTL => i64::from(bus.get32(divu::DVDNTH)) << 32 | i64::from(access.value),
            _ => return,
        };
        if divisor == 0 || i32::try_from(dividend / divisor).is_err() {
            bus.set32(divu::DVCR, divu::DVCR_OVF);
            return;
        }
        bus.set32(divu::DVDNT, (dividend / divisor) as u32);
        bus.set32(divu::DVDNTL, (dividend / divisor) as u32);
        bus.set32(divu::DVDNTH, (dividend % divisor) as u32);
    }

    #[test]
    fn the_divider_divides_and_says_when_it_cannot() {
        let mut bus = Fake::new();
        bus.on_write(divider);
        assert_eq!(divu::divide(&mut bus, -100, 7), Some((-14, -2)));
        assert_eq!(bus.writes()[..2], [w32(0xffff_ff00, 7), w32(0xffff_ff04, (-100_i32) as u32)]);
        bus.clear_log();
        assert_eq!(divu::divide64(&mut bus, 0x1_0000_0005, 0x10000), Some((0x10000, 5)));
        assert!(bus.wrote(&[w32(0xffff_ff00, 0x10000), w32(0xffff_ff10, 1), w32(0xffff_ff14, 5)]));
        assert_eq!(divu::divide(&mut bus, 1, 0), None);
        assert_eq!(bus.get32(divu::DVCR), 0, "the overflow flag is cleared");
        assert_eq!(divu::divide64(&mut bus, i64::MAX, 1), None);
    }

    #[test]
    fn a_dma_transfer_is_set_up_with_the_channel_off_and_then_started() {
        let mut bus = Fake::new();
        let control = dmac::chcr(dmac::Step::Up, dmac::Step::Fixed, dmac::Unit::Long);
        assert_eq!(control, 0x4a11);
        dmac::start(&mut bus, 1, 0x0600_1000, 0x05e0_0000, 0x100, control);
        assert!(bus.wrote(&[
            w32(0xffff_ff9c, 0),
            w32(0xffff_ff90, 0x0600_1000),
            w32(0xffff_ff94, 0x05e0_0000),
            w32(0xffff_ff98, 0x100),
            w32(0xffff_ff9c, 0x4a11),
            w32(0xffff_ffb0, 1),
        ]));
        assert!(!dmac::done(&mut bus, 1));
        bus.set32(dmac::CHCR0 + dmac::CHANNEL, 0x4a13);
        assert!(dmac::done(&mut bus, 1));
    }

    #[test]
    fn the_cache_is_emptied_before_it_is_turned_on() {
        let mut bus = Fake::new();
        cache::enable(&mut bus);
        cache::disable(&mut bus);
        assert!(bus.wrote(&[w8(0xffff_fe92, 0), w8(0xffff_fe92, 0x10), w8(0xffff_fe92, 0x01), w8(0xffff_fe92, 0)]));
    }
}
