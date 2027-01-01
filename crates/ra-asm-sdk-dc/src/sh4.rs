//! The SH-4's own modules, at their `P4` addresses: the cache and store queue control, the
//! interrupt controller, the three timers, the serial port with its FIFO, and the DMA
//! controller; then the status register's bits, the event codes an exception or an interrupt
//! leaves, and where each enters the program.
//!
//! The access layer here starts and reads a timer and writes text through the serial port.

/// The peripheral clock the timers and the serial port count: a quarter of the processor's 200 MHz.
pub const PERIPHERAL_CLOCK: u32 = 50_000_000;

/// The cache, the MMU's registers and the store queues' areas.
pub mod ccn {
    /// The page the MMU is asked for, and the address space's number.
    pub const PTEH: u32 = 0xff00_0000;
    /// The page a translation gives, and its protection.
    pub const PTEL: u32 = 0xff00_0004;
    /// The base of the page table, for the program's own use.
    pub const TTB: u32 = 0xff00_0008;
    /// The address the last MMU or address exception was at.
    pub const TEA: u32 = 0xff00_000c;
    /// The MMU's control.
    pub const MMUCR: u32 = 0xff00_0010;
    /// The cache's control.
    pub const CCR: u32 = 0xff00_001c;
    /// The number a `trapa` was given, times four.
    pub const TRA: u32 = 0xff00_0020;
    /// The event code of the last exception.
    pub const EXPEVT: u32 = 0xff00_0024;
    /// The event code of the last interrupt.
    pub const INTEVT: u32 = 0xff00_0028;
    /// The area the first store queue sends to.
    pub const QACR0: u32 = 0xff00_0038;
    /// The area the second store queue sends to.
    pub const QACR1: u32 = 0xff00_003c;

    /// `CCR`: the data cache is on.
    pub const CCR_OCE: u32 = 1 << 0;
    /// `CCR`: a write to `P1` goes through to memory at once.
    pub const CCR_WT: u32 = 1 << 1;
    /// `CCR`: a write to `P0` and `P3` is kept in the cache and copied back later.
    pub const CCR_CB: u32 = 1 << 2;
    /// `CCR`: written as one, empties the data cache.
    pub const CCR_OCI: u32 = 1 << 3;
    /// `CCR`: half the data cache is plain RAM.
    pub const CCR_ORA: u32 = 1 << 5;
    /// `CCR`: the data cache's entry is picked by bit 25 of the address.
    pub const CCR_OIX: u32 = 1 << 7;
    /// `CCR`: the instruction cache is on.
    pub const CCR_ICE: u32 = 1 << 8;
    /// `CCR`: written as one, empties the instruction cache.
    pub const CCR_ICI: u32 = 1 << 11;
    /// `CCR`: the instruction cache's entry is picked by bit 25 of the address.
    pub const CCR_IIX: u32 = 1 << 15;

    /// What `QACR0` or `QACR1` holds to send its queue into the 64 MiB that `address` is in.
    pub const fn queue_area(address: u32) -> u32 {
        (address >> 24) & 0x1c
    }
}

/// The interrupt controller: the priority of each on-chip source, four bits a source, 0 for off
/// to 15.
pub mod intc {
    /// The control: how the `NMI` pin and the four `IRL` pins are read.
    pub const ICR: u32 = 0xffd0_0000;
    /// The priorities of the three timers and the on-chip clock.
    pub const IPRA: u32 = 0xffd0_0004;
    /// The priorities of the watchdog, the memory refresh and the first serial port.
    pub const IPRB: u32 = 0xffd0_0008;
    /// The priorities of the port pins, the DMA controller, the serial port with the FIFO and the debugger.
    pub const IPRC: u32 = 0xffd0_000c;

    /// `ICR`: the four `IRL` pins are four lines of their own and not one level.
    pub const ICR_IRLM: u16 = 1 << 7;

    /// `IPRA`: the shift of timer 0's priority.
    pub const IPRA_TMU0: u32 = 12;
    /// `IPRA`: the shift of timer 1's priority.
    pub const IPRA_TMU1: u32 = 8;
    /// `IPRA`: the shift of timer 2's priority.
    pub const IPRA_TMU2: u32 = 4;
    /// `IPRA`: the shift of the on-chip clock's priority.
    pub const IPRA_RTC: u32 = 0;
    /// `IPRB`: the shift of the watchdog's priority.
    pub const IPRB_WDT: u32 = 12;
    /// `IPRB`: the shift of the memory refresh's priority.
    pub const IPRB_REF: u32 = 8;
    /// `IPRB`: the shift of the first serial port's priority.
    pub const IPRB_SCI: u32 = 4;
    /// `IPRC`: the shift of the port pins' priority.
    pub const IPRC_GPIO: u32 = 12;
    /// `IPRC`: the shift of the DMA controller's priority.
    pub const IPRC_DMAC: u32 = 8;
    /// `IPRC`: the shift of the priority of the serial port with the FIFO.
    pub const IPRC_SCIF: u32 = 4;
    /// `IPRC`: the shift of the debugger's priority.
    pub const IPRC_HUDI: u32 = 0;

    /// A priority register with the source at `shift` set to `level`.
    pub const fn with_priority(register: u16, shift: u32, level: u8) -> u16 {
        (register & !(0xf << shift)) | ((level as u16 & 0xf) << shift)
    }
}

/// The timer unit: three channels, each counting down from its constant at a division of the
/// peripheral clock.
pub mod tmu {
    use crate::bus::Bus;

    /// The output control of the timer's pin, 8 bits.
    pub const TOCR: u32 = 0xffd8_0000;
    /// Which channels run, a bit each, 8 bits.
    pub const TSTR: u32 = 0xffd8_0004;
    /// Channel 0's constant, which the counter starts again from.
    pub const TCOR0: u32 = 0xffd8_0008;
    /// Channel 0's counter.
    pub const TCNT0: u32 = 0xffd8_000c;
    /// Channel 0's control, 16 bits.
    pub const TCR0: u32 = 0xffd8_0010;
    /// The bytes from one channel's registers to the next's.
    pub const CHANNEL_STEP: u32 = 12;
    /// The number of channels.
    pub const CHANNELS: u32 = 3;
    /// Channel 2's input capture.
    pub const TCPR2: u32 = 0xffd8_002c;

    /// The constant register of `channel`.
    pub const fn tcor(channel: u32) -> u32 {
        TCOR0 + CHANNEL_STEP * channel
    }

    /// The counter of `channel`.
    pub const fn tcnt(channel: u32) -> u32 {
        TCNT0 + CHANNEL_STEP * channel
    }

    /// The control register of `channel`.
    pub const fn tcr(channel: u32) -> u32 {
        TCR0 + CHANNEL_STEP * channel
    }

    /// `TCR`: the bits that pick the division of the clock.
    pub const TCR_TPSC: u16 = 0b111;
    /// `TCR`: the counter interrupts when it passes zero.
    pub const TCR_UNIE: u16 = 1 << 5;
    /// `TCR`: the counter has passed zero; cleared by writing a zero.
    pub const TCR_UNF: u16 = 1 << 8;

    /// The division of the peripheral clock a channel counts.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Prescale {
        /// A quarter.
        By4 = 0,
        /// A sixteenth.
        By16 = 1,
        /// One in 64.
        By64 = 2,
        /// One in 256.
        By256 = 3,
        /// One in 1024.
        By1024 = 4,
    }

    impl Prescale {
        /// The divisor.
        pub const fn divisor(self) -> u32 {
            4 << (2 * self as u32)
        }
    }

    /// Starts `channel` counting down from `count`, again and again, with or without its interrupt.
    pub fn start(bus: &mut impl Bus, channel: u32, prescale: Prescale, count: u32, interrupt: bool) {
        stop(bus, channel);
        bus.write32(tcor(channel), count);
        bus.write32(tcnt(channel), count);
        bus.write16(tcr(channel), prescale as u16 | if interrupt { TCR_UNIE } else { 0 });
        let running = bus.read8(TSTR);
        bus.write8(TSTR, running | (1 << channel));
    }

    /// Stops `channel` where it is.
    pub fn stop(bus: &mut impl Bus, channel: u32) {
        let running = bus.read8(TSTR);
        bus.write8(TSTR, running & !(1 << channel));
    }

    /// The counter of `channel` now.
    pub fn count(bus: &mut impl Bus, channel: u32) -> u32 {
        bus.read32(tcnt(channel))
    }

    /// Whether `channel` has passed zero since the last call, which clears the flag.
    pub fn passed_zero(bus: &mut impl Bus, channel: u32) -> bool {
        let control = bus.read16(tcr(channel));
        if control & TCR_UNF != 0 {
            bus.write16(tcr(channel), control & !TCR_UNF);
        }
        control & TCR_UNF != 0
    }
}

/// The serial port with the FIFO: the port on the back of the console.
pub mod scif {
    use crate::bus::Bus;

    /// The mode: the frame's bits, parity and stop, and the clock's division, 16 bits.
    pub const SCSMR2: u32 = 0xffe8_0000;
    /// The bit rate's divisor, 8 bits.
    pub const SCBRR2: u32 = 0xffe8_0004;
    /// The control: the transmitter, the receiver and their interrupts, 16 bits.
    pub const SCSCR2: u32 = 0xffe8_0008;
    /// The transmit FIFO's way in, 8 bits.
    pub const SCFTDR2: u32 = 0xffe8_000c;
    /// The status, 16 bits.
    pub const SCFSR2: u32 = 0xffe8_0010;
    /// The receive FIFO's way out, 8 bits.
    pub const SCFRDR2: u32 = 0xffe8_0014;
    /// The FIFO's control, 16 bits.
    pub const SCFCR2: u32 = 0xffe8_0018;
    /// The count of bytes in each FIFO, 16 bits.
    pub const SCFDR2: u32 = 0xffe8_001c;
    /// The port's pins, 16 bits.
    pub const SCSPTR2: u32 = 0xffe8_0020;
    /// The line's status: the receive overrun, 16 bits.
    pub const SCLSR2: u32 = 0xffe8_0024;

    /// `SCSCR2`: the transmit FIFO interrupts when it has room.
    pub const SCSCR_TIE: u16 = 1 << 7;
    /// `SCSCR2`: the receive FIFO interrupts when it has data.
    pub const SCSCR_RIE: u16 = 1 << 6;
    /// `SCSCR2`: the transmitter is on.
    pub const SCSCR_TE: u16 = 1 << 5;
    /// `SCSCR2`: the receiver is on.
    pub const SCSCR_RE: u16 = 1 << 4;

    /// `SCFSR2`: a byte in the receive FIFO came with an error.
    pub const SCFSR_ER: u16 = 1 << 7;
    /// `SCFSR2`: the transmitter has sent everything.
    pub const SCFSR_TEND: u16 = 1 << 6;
    /// `SCFSR2`: the transmit FIFO has room.
    pub const SCFSR_TDFE: u16 = 1 << 5;
    /// `SCFSR2`: a break was received.
    pub const SCFSR_BRK: u16 = 1 << 4;
    /// `SCFSR2`: the next byte to read has a framing error.
    pub const SCFSR_FER: u16 = 1 << 3;
    /// `SCFSR2`: the next byte to read has a parity error.
    pub const SCFSR_PER: u16 = 1 << 2;
    /// `SCFSR2`: the receive FIFO is filled to its trigger.
    pub const SCFSR_RDF: u16 = 1 << 1;
    /// `SCFSR2`: the receive FIFO holds bytes short of its trigger and no more are coming.
    pub const SCFSR_DR: u16 = 1 << 0;

    /// `SCFCR2`: the modem's flow control lines are used.
    pub const SCFCR_MCE: u16 = 1 << 3;
    /// `SCFCR2`: the transmit FIFO is held empty.
    pub const SCFCR_TFRST: u16 = 1 << 2;
    /// `SCFCR2`: the receive FIFO is held empty.
    pub const SCFCR_RFRST: u16 = 1 << 1;
    /// `SCFCR2`: the transmitter is looped back to the receiver.
    pub const SCFCR_LOOP: u16 = 1 << 0;

    /// The bytes either FIFO holds.
    pub const FIFO_BYTES: u16 = 16;

    /// The bytes waiting in the receive FIFO, from `SCFDR2`.
    pub const fn received(scfdr: u16) -> u16 {
        scfdr & 0x1f
    }

    /// The bytes waiting in the transmit FIFO, from `SCFDR2`.
    pub const fn queued(scfdr: u16) -> u16 {
        (scfdr >> 8) & 0x1f
    }

    /// What `SCBRR2` holds for a bit rate, with the peripheral clock undivided: the nearest
    /// whole divisor.
    pub const fn divisor(baud: u32) -> u8 {
        ((super::PERIPHERAL_CLOCK + 16 * baud) / (32 * baud) - 1) as u8
    }

    /// Sets the port to 8 bits, no parity, one stop bit at `baud`, both FIFOs empty, and turns
    /// the transmitter and the receiver on. The first byte should wait one bit's time after this.
    pub fn init(bus: &mut impl Bus, baud: u32) {
        bus.write16(SCSCR2, 0);
        bus.write16(SCFCR2, SCFCR_TFRST | SCFCR_RFRST);
        bus.write16(SCSMR2, 0);
        bus.write8(SCBRR2, divisor(baud));
        bus.write16(SCFCR2, 0);
        // A flag is cleared by a zero written after it was read as a one.
        bus.read16(SCFSR2);
        bus.write16(SCFSR2, 0);
        bus.read16(SCLSR2);
        bus.write16(SCLSR2, 0);
        bus.write16(SCSCR2, SCSCR_TE | SCSCR_RE);
    }

    /// Sends one byte, waiting for room in the transmit FIFO first.
    pub fn write_byte(bus: &mut impl Bus, byte: u8) {
        let status = loop {
            let status = bus.read16(SCFSR2);
            if status & SCFSR_TDFE != 0 {
                break status;
            }
        };
        bus.write8(SCFTDR2, byte);
        bus.write16(SCFSR2, status & !(SCFSR_TDFE | SCFSR_TEND));
    }

    /// Sends the bytes of `text`.
    pub fn write(bus: &mut impl Bus, text: &str) {
        for byte in text.bytes() {
            write_byte(bus, byte);
        }
    }

    /// Sends `text` and a line feed, and waits until the last bit has left.
    pub fn write_line(bus: &mut impl Bus, text: &str) {
        write(bus, text);
        write_byte(bus, b'\n');
        flush(bus);
    }

    /// Waits until the transmitter has sent everything.
    pub fn flush(bus: &mut impl Bus) {
        while bus.read16(SCFSR2) & SCFSR_TEND == 0 {}
    }

    /// The next byte received, if one is waiting.
    pub fn read_byte(bus: &mut impl Bus) -> Option<u8> {
        if received(bus.read16(SCFDR2)) == 0 {
            return None;
        }
        let byte = bus.read8(SCFRDR2);
        let status = bus.read16(SCFSR2);
        bus.write16(SCFSR2, status & !(SCFSR_RDF | SCFSR_DR));
        Some(byte)
    }
}

/// The DMA controller: four channels. On this console channel 2 feeds the tile accelerator and
/// the other devices' transfers are Holly's own.
pub mod dmac {
    /// Channel 0's source address.
    pub const SAR0: u32 = 0xffa0_0000;
    /// Channel 0's destination address.
    pub const DAR0: u32 = 0xffa0_0004;
    /// Channel 0's count of transfers left.
    pub const DMATCR0: u32 = 0xffa0_0008;
    /// Channel 0's control.
    pub const CHCR0: u32 = 0xffa0_000c;
    /// The bytes from one channel's registers to the next's.
    pub const CHANNEL_STEP: u32 = 0x10;
    /// The number of channels.
    pub const CHANNELS: u32 = 4;
    /// The controller's operation register.
    pub const DMAOR: u32 = 0xffa0_0040;
    /// The channel that feeds the tile accelerator.
    pub const TA_CHANNEL: u32 = 2;

    /// The source address register of `channel`.
    pub const fn sar(channel: u32) -> u32 {
        SAR0 + CHANNEL_STEP * channel
    }

    /// The destination address register of `channel`.
    pub const fn dar(channel: u32) -> u32 {
        DAR0 + CHANNEL_STEP * channel
    }

    /// The count register of `channel`.
    pub const fn dmatcr(channel: u32) -> u32 {
        DMATCR0 + CHANNEL_STEP * channel
    }

    /// The control register of `channel`.
    pub const fn chcr(channel: u32) -> u32 {
        CHCR0 + CHANNEL_STEP * channel
    }

    /// `CHCR`: the channel is on.
    pub const CHCR_DE: u32 = 1 << 0;
    /// `CHCR`: the transfer has ended.
    pub const CHCR_TE: u32 = 1 << 1;
    /// `CHCR`: the channel interrupts at its end.
    pub const CHCR_IE: u32 = 1 << 2;
    /// `CHCR`: the shift of the transfer's size, three bits; 4 is 32 bytes at a time.
    pub const CHCR_TS: u32 = 4;
    /// `CHCR`: the channel takes the bus for the whole transfer.
    pub const CHCR_TM: u32 = 1 << 7;
    /// `CHCR`: the shift of what asks for a transfer, four bits.
    pub const CHCR_RS: u32 = 8;
    /// `CHCR`: the shift of the source's step, two bits: 0 stands, 1 goes up, 2 goes down.
    pub const CHCR_SM: u32 = 12;
    /// `CHCR`: the shift of the destination's step, two bits.
    pub const CHCR_DM: u32 = 14;

    /// `DMAOR`: the controller is on.
    pub const DMAOR_DME: u32 = 1 << 0;
    /// `DMAOR`: an `NMI` came during a transfer.
    pub const DMAOR_NMIF: u32 = 1 << 1;
    /// `DMAOR`: an address error stopped a transfer.
    pub const DMAOR_AE: u32 = 1 << 2;
    /// `DMAOR`: a device on the bus asks for transfers by itself, as Holly does.
    pub const DMAOR_DDT: u32 = 1 << 15;
}

/// The status register's bits.
pub mod sr {
    /// The last carry, borrow or comparison.
    pub const T: u32 = 1 << 0;
    /// Saturation of the multiply and accumulate.
    pub const S: u32 = 1 << 1;
    /// The shift of the interrupt mask, four bits: only a higher level gets through.
    pub const IMASK: u32 = 4;
    /// The FPU is off: its instructions raise an exception.
    pub const FD: u32 = 1 << 15;
    /// Exceptions and interrupts are blocked.
    pub const BL: u32 = 1 << 28;
    /// The second bank of `r0` to `r7` is the one in use.
    pub const RB: u32 = 1 << 29;
    /// Privileged mode.
    pub const MD: u32 = 1 << 30;
}

/// The code an exception leaves in `EXPEVT` or an interrupt in `INTEVT`.
pub mod event {
    /// The power-on reset.
    pub const POWER_ON: u32 = 0x000;
    /// The manual reset.
    pub const MANUAL_RESET: u32 = 0x020;
    /// No page for a read.
    pub const TLB_MISS_READ: u32 = 0x040;
    /// No page for a write.
    pub const TLB_MISS_WRITE: u32 = 0x060;
    /// The first write to a page.
    pub const FIRST_WRITE: u32 = 0x080;
    /// A read the page's protection forbids.
    pub const PROTECTION_READ: u32 = 0x0a0;
    /// A write the page's protection forbids.
    pub const PROTECTION_WRITE: u32 = 0x0c0;
    /// A read at a bad address.
    pub const ADDRESS_READ: u32 = 0x0e0;
    /// A write at a bad address.
    pub const ADDRESS_WRITE: u32 = 0x100;
    /// An exception of the FPU.
    pub const FPU: u32 = 0x120;
    /// `trapa`.
    pub const TRAP: u32 = 0x160;
    /// An instruction that is none.
    pub const ILLEGAL: u32 = 0x180;
    /// An instruction that may not be in a delay slot.
    pub const ILLEGAL_SLOT: u32 = 0x1a0;
    /// The non-maskable interrupt.
    pub const NMI: u32 = 0x1c0;
    /// The debugger's break.
    pub const USER_BREAK: u32 = 0x1e0;
    /// Timer 0 passed zero.
    pub const TMU0: u32 = 0x400;
    /// Timer 1 passed zero.
    pub const TMU1: u32 = 0x420;
    /// Timer 2 passed zero.
    pub const TMU2: u32 = 0x440;
    /// Timer 2 captured its input.
    pub const TMU2_CAPTURE: u32 = 0x460;
    /// DMA channel 0 ended; the next three follow, 0x20 apart.
    pub const DMAC0: u32 = 0x640;
    /// DMA channel 2 ended: the tile accelerator's.
    pub const DMAC2: u32 = 0x680;
    /// A DMA address error.
    pub const DMAC_ERROR: u32 = 0x6c0;
    /// The serial port with the FIFO: a receive error.
    pub const SCIF_ERROR: u32 = 0x700;
    /// The serial port with the FIFO: data received.
    pub const SCIF_RECEIVE: u32 = 0x720;
    /// The serial port with the FIFO: a break.
    pub const SCIF_BREAK: u32 = 0x740;
    /// The serial port with the FIFO: room to transmit.
    pub const SCIF_TRANSMIT: u32 = 0x760;
    /// An FPU instruction with the FPU off.
    pub const FPU_OFF: u32 = 0x800;
    /// An FPU instruction in a delay slot with the FPU off.
    pub const FPU_OFF_SLOT: u32 = 0x820;

    /// The code of the interrupt the `IRL` pins ask for at `level`, 1 to 15.
    pub const fn irl(level: u32) -> u32 {
        0x200 + 0x20 * (15 - level)
    }

    /// Holly's interrupts of its highest level, 6: what `IML6` lets through.
    pub const HOLLY_LEVEL_6: u32 = irl(6);
    /// Holly's interrupts of level 4.
    pub const HOLLY_LEVEL_4: u32 = irl(4);
    /// Holly's interrupts of level 2.
    pub const HOLLY_LEVEL_2: u32 = irl(2);
}

/// Where the processor goes for each kind of event.
pub mod vector {
    /// A reset starts here, in the boot ROM, whatever `VBR` holds.
    pub const RESET: u32 = 0xa000_0000;
    /// An exception enters at `VBR` plus this.
    pub const EXCEPTION: u32 = 0x100;
    /// A miss of the MMU enters at `VBR` plus this.
    pub const TLB_MISS: u32 = 0x400;
    /// An interrupt enters at `VBR` plus this.
    pub const INTERRUPT: u32 = 0x600;
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::bus::{Access, Bus, FakeBus};
    use crate::repo;

    #[test]
    fn the_registers_agree_with_the_machine() {
        let platform = repo::PLATFORM;
        assert_eq!(repo::constant(platform, "INTC"), u64::from(intc::ICR));
        assert_eq!(repo::constant(platform, "TMU"), u64::from(tmu::TOCR));
        assert_eq!(repo::constant(platform, "TSTR"), u64::from(tmu::TSTR));
        assert_eq!(repo::constant(platform, "TIMERS"), u64::from(tmu::TCOR0));
        assert_eq!(repo::constant(platform, "TIMERS_END"), u64::from(tmu::tcr(2) + 4));
        assert_eq!(repo::constant(platform, "SCIF"), u64::from(scif::SCSMR2));
        assert_eq!(repo::constant(platform, "SCFTDR2"), u64::from(scif::SCFTDR2));
        assert_eq!(repo::constant(platform, "SCFSR2"), u64::from(scif::SCFSR2));
        assert_eq!(repo::constant(platform, "CLOCK") / repo::constant(platform, "PERIPHERAL"), u64::from(PERIPHERAL_CLOCK));
        // The machine's timer: the channels 12 bytes apart, the flag and the interrupt's bit, the
        // five divisions; and its serial port idle with room.
        assert!(platform.contains("(at - TIMERS) / 12"));
        assert!(platform.contains("timer.control & 0x120 == 0x120"));
        assert_eq!(tmu::TCR_UNF | tmu::TCR_UNIE, 0x120);
        assert!(platform.contains("[4, 16, 64, 256, 1024]"));
        let divisors = [tmu::Prescale::By4, tmu::Prescale::By16, tmu::Prescale::By64, tmu::Prescale::By256, tmu::Prescale::By1024];
        assert_eq!(divisors.map(tmu::Prescale::divisor), [4, 16, 64, 256, 1024]);
        assert!(platform.contains("SCFSR2 => 0x60"));
        assert_eq!(scif::SCFSR_TEND | scif::SCFSR_TDFE, 0x60);
    }

    #[test]
    fn the_cache_control_is_where_the_machine_says_no_device_is() {
        assert!(repo::PLATFORM.contains("fold(0xff00_001c), None"));
        assert_eq!(ccn::CCR, 0xff00_001c);
        assert_eq!(ccn::queue_area(crate::map::TA_POLYGON), 0x10);
    }

    #[test]
    fn hollys_levels_have_their_codes() {
        assert_eq!((event::irl(15), event::irl(1)), (0x200, 0x3c0));
        assert_eq!((event::HOLLY_LEVEL_6, event::HOLLY_LEVEL_4, event::HOLLY_LEVEL_2), (0x320, 0x360, 0x3a0));
        assert_eq!(intc::with_priority(0xffff, intc::IPRC_SCIF, 3), 0xff3f);
    }

    #[test]
    fn a_timer_is_stopped_loaded_and_started() {
        let mut bus = FakeBus::new();
        bus.set(tmu::TSTR, 0b100);
        tmu::start(&mut bus, 0, tmu::Prescale::By64, 999, true);
        assert_eq!(
            bus.writes().collect::<Vec<_>>(),
            [
                Access::write8(tmu::TSTR, 0b100),
                Access::write32(0xffd8_0008, 999),
                Access::write32(0xffd8_000c, 999),
                Access::write16(0xffd8_0010, 0x22),
                Access::write8(tmu::TSTR, 0b101),
            ]
        );
        assert_eq!(tmu::count(&mut bus, 0), 999);
        bus.set(tmu::tcr(0), 0x122);
        bus.clear_log();
        assert!(tmu::passed_zero(&mut bus, 0));
        assert!(!tmu::passed_zero(&mut bus, 0), "the flag was cleared");
        assert_eq!(bus.writes().collect::<Vec<_>>(), [Access::write16(tmu::TCR0, 0x22)]);
    }

    #[test]
    fn the_serial_port_is_set_up_for_its_bit_rate() {
        assert_eq!((scif::divisor(57600), scif::divisor(115_200), scif::divisor(9600)), (26, 13, 162));
        let mut bus = FakeBus::new();
        scif::init(&mut bus, 57600);
        assert_eq!(
            bus.writes().collect::<Vec<_>>(),
            [
                Access::write16(scif::SCSCR2, 0),
                Access::write16(scif::SCFCR2, 0x06),
                Access::write16(scif::SCSMR2, 0),
                Access::write8(scif::SCBRR2, 26),
                Access::write16(scif::SCFCR2, 0),
                Access::write16(scif::SCFSR2, 0),
                Access::write16(scif::SCLSR2, 0),
                Access::write16(scif::SCSCR2, 0x30),
            ]
        );
    }

    #[test]
    fn a_line_goes_out_a_byte_at_a_time_when_there_is_room() {
        let mut bus = FakeBus::new();
        // The status the machine always shows: room, and everything sent.
        bus.pin(scif::SCFSR2, 0x60);
        scif::write_line(&mut bus, "hi");
        let sent: Vec<u8> = bus.writes().filter(|access| access.address == scif::SCFTDR2).map(|access| access.value as u8).collect();
        assert_eq!(sent, b"hi\n");
        assert_eq!(
            bus.writes().take(2).collect::<Vec<_>>(),
            [Access::write8(0xffe8_000c, b'h'), Access::write16(0xffe8_0010, 0)],
            "the byte, then the two flags cleared"
        );
        // Every byte waited for the status first, and the line for its end.
        assert_eq!(bus.log().iter().filter(|access| access.address == scif::SCFSR2 && access.bits == 16).count(), 7);
    }

    #[test]
    fn a_received_byte_is_read_when_one_waits() {
        let mut bus = FakeBus::new();
        assert_eq!(scif::read_byte(&mut bus), None);
        bus.set(scif::SCFDR2, 0x0301);
        bus.set(scif::SCFRDR2, u32::from(b'k'));
        bus.write16(scif::SCFSR2, 0x62);
        assert_eq!(scif::read_byte(&mut bus), Some(b'k'));
        assert_eq!(bus.get(scif::SCFSR2), 0x60);
        assert_eq!((scif::received(0x0301), scif::queued(0x0301)), (1, 3));
    }
}
