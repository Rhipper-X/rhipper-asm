//! The external interface: three channels of a clocked serial bus. The memory cards are the
//! first device of channels 0 and 1; the clock, its few bytes of settings and the boot ROM are
//! the second device of channel 0. Every register is 32 bits.
//!
//! A transfer goes like this: select a device and a clock rate, then move one to four bytes
//! through the data register as often as the device's command needs, then deselect.

use crate::bus::{Bus, Stuck, wait32};
use crate::map::EXI;

/// The bytes from one channel's registers to the next channel's.
pub const CHANNEL: u32 = 0x14;
/// Channel 0's parameter register: the device selected, the clock and the interrupts.
pub const CSR: u32 = EXI;
/// Channel 0's DMA address.
pub const MAR: u32 = EXI + 0x04;
/// Channel 0's DMA length.
pub const LENGTH: u32 = EXI + 0x08;
/// Channel 0's control register.
pub const CR: u32 = EXI + 0x0c;
/// Channel 0's data register: the bytes of an immediate transfer, the first the highest.
pub const DATA: u32 = EXI + 0x10;

/// The parameters: the device's interrupt may reach the processor.
pub const CSR_EXI_ENABLE: u32 = 1 << 0;
/// The parameters: the device interrupts. A write of one acknowledges it.
pub const CSR_EXI_INTERRUPT: u32 = 1 << 1;
/// The parameters: the end of a transfer may interrupt.
pub const CSR_TC_ENABLE: u32 = 1 << 2;
/// The parameters: a transfer ended. A write of one acknowledges it.
pub const CSR_TC_INTERRUPT: u32 = 1 << 3;
/// The parameters: the shift of the clock, three bits; see [`Clock`].
pub const CSR_CLOCK: u32 = 4;
/// The parameters: the shift of the three select lines, one bit a device.
pub const CSR_SELECT: u32 = 7;
/// The parameters: a device being plugged in or pulled may interrupt.
pub const CSR_EXT_ENABLE: u32 = 1 << 10;
/// The parameters: a device was plugged in or pulled. A write of one acknowledges it.
pub const CSR_EXT_INTERRUPT: u32 = 1 << 11;
/// The parameters: a device is plugged into the channel's slot.
pub const CSR_PRESENT: u32 = 1 << 12;
/// The parameters a select keeps: the three interrupt enables.
pub const CSR_ENABLES: u32 = CSR_EXI_ENABLE | CSR_TC_ENABLE | CSR_EXT_ENABLE;

/// The control: the transfer runs; it clears when the transfer ends.
pub const CR_START: u32 = 1 << 0;
/// The control: the transfer is a DMA, not immediate.
pub const CR_DMA: u32 = 1 << 1;
/// The control: the shift of the direction, two bits; see [`Direction`].
pub const CR_DIRECTION: u32 = 2;
/// The control: the shift of the bytes of an immediate transfer less one, two bits.
pub const CR_BYTES: u32 = 4;

/// The rate of a channel's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    /// 1 MHz.
    Mhz1 = 0,
    /// 2 MHz.
    Mhz2 = 1,
    /// 4 MHz.
    Mhz4 = 2,
    /// 8 MHz.
    Mhz8 = 3,
    /// 16 MHz.
    Mhz16 = 4,
    /// 32 MHz.
    Mhz32 = 5,
}

/// Which way a transfer's bytes go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// From the device.
    Read = 0,
    /// To the device.
    Write = 1,
    /// Both at once.
    Both = 2,
}

/// The memory card slot A: channel 0, device 0.
pub const CARD_A: (u32, u32) = (0, 0);
/// The memory card slot B: channel 1, device 0.
pub const CARD_B: (u32, u32) = (1, 0);
/// The clock, the settings and the boot ROM: channel 0, device 1.
pub const CLOCK_AND_ROM: (u32, u32) = (0, 1);

/// The address that reads the clock: the seconds since the start of the year 2000, four bytes,
/// before the settings' correction is added.
pub const RTC_READ: u32 = 0x2000_0000;
/// The address that reads the 64 bytes of settings.
pub const SRAM_READ: u32 = 0x2000_0100;
/// What is added to an address of the clock or the settings to write there.
pub const RTC_WRITE: u32 = 0x8000_0000;

/// The address of a register of `channel`, 0 to 2.
const fn register(channel: u32, register: u32) -> u32 {
    register + CHANNEL * (channel % 3)
}

/// Selects `device`, 0 to 2, of `channel` at the clock `clock`, keeping the channel's interrupt
/// enables.
pub fn select(bus: &mut impl Bus, channel: u32, device: u32, clock: Clock) {
    let csr = register(channel, CSR);
    let enables = bus.read32(csr) & CSR_ENABLES;
    bus.write32(csr, enables | (clock as u32) << CSR_CLOCK | (1 << (device % 3)) << CSR_SELECT);
}

/// Deselects every device of `channel`.
pub fn deselect(bus: &mut impl Bus, channel: u32) {
    let csr = register(channel, CSR);
    let enables = bus.read32(csr) & CSR_ENABLES;
    bus.write32(csr, enables);
}

/// Whether a device is plugged into the slot of `channel`.
pub fn present(bus: &mut impl Bus, channel: u32) -> bool {
    bus.read32(register(channel, CSR)) & CSR_PRESENT != 0
}

/// Moves `bytes` bytes, one to four, through the data register of `channel`: `data` goes out,
/// its first byte the highest of the word, and what came in is given the same way. The channel
/// is read at most `limit` times for the transfer's end.
pub fn transfer(bus: &mut impl Bus, channel: u32, data: u32, bytes: u32, direction: Direction, limit: u32) -> Result<u32, Stuck> {
    let bytes = bytes.clamp(1, 4);
    bus.write32(register(channel, DATA), data);
    bus.write32(register(channel, CR), CR_START | (direction as u32) << CR_DIRECTION | (bytes - 1) << CR_BYTES);
    wait32(bus, register(channel, CR), CR_START, 0, limit)?;
    Ok(bus.read32(register(channel, DATA)))
}

/// Reads the clock: the seconds since the start of the year 2000, before the settings'
/// correction.
pub fn read_clock(bus: &mut impl Bus, limit: u32) -> Result<u32, Stuck> {
    let (channel, device) = CLOCK_AND_ROM;
    select(bus, channel, device, Clock::Mhz8);
    let seconds =
        transfer(bus, channel, RTC_READ, 4, Direction::Write, limit).and_then(|_| transfer(bus, channel, 0, 4, Direction::Read, limit));
    deselect(bus, channel);
    seconds
}

/// The commands of a memory card, each the first byte sent after the select.
pub mod card {
    /// Reads from the card: four bytes of address, four bytes of nothing, then the data.
    pub const READ: u8 = 0x52;
    /// Sets whether the card may interrupt.
    pub const INTERRUPT_ENABLE: u8 = 0x81;
    /// Reads the status byte.
    pub const STATUS: u8 = 0x83;
    /// Clears the status.
    pub const CLEAR_STATUS: u8 = 0x89;
    /// Erases the sector of the address that follows.
    pub const ERASE_SECTOR: u8 = 0xf1;
    /// Writes a page at the address that follows.
    pub const WRITE_PAGE: u8 = 0xf2;

    /// The status: the card is ready for a command.
    pub const STATUS_READY: u8 = 1 << 0;
    /// The status: the card is busy erasing or writing.
    pub const STATUS_BUSY: u8 = 1 << 7;

    /// The bytes of a sector, the unit of an erase.
    pub const SECTOR: u32 = 0x2000;
    /// The bytes of a page, the most one write takes.
    pub const PAGE: u32 = 128;

    /// The five bytes that start a read at byte `address` of the card.
    pub const fn read(address: u32) -> [u8; 5] {
        [READ, (address >> 17) as u8 & 0x7f, (address >> 9) as u8, (address >> 7) as u8 & 3, address as u8 & 0x7f]
    }
}

/// The serial adapter that plugs into a memory card slot and carries bytes to a development
/// machine.
pub mod gecko {
    use super::{Clock, Direction, deselect, select, transfer};
    use crate::bus::{Bus, Stuck};

    /// The command that sends a byte, with the byte in bits 20 to 27.
    pub const SEND: u32 = 0xb000_0000;
    /// The answer's bit that says the adapter took the byte.
    pub const TAKEN: u32 = 0x0400_0000;

    /// Sends one byte through the adapter in the slot of `channel` and says whether the adapter
    /// took it.
    pub fn send(bus: &mut impl Bus, channel: u32, byte: u8, limit: u32) -> Result<bool, Stuck> {
        select(bus, channel, 0, Clock::Mhz32);
        let answer = transfer(bus, channel, SEND | u32::from(byte) << 20, 2, Direction::Both, limit);
        deselect(bus, channel);
        Ok(answer? & TAKEN != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Fake, w32};

    /// Plays a channel: a transfer ends at once.
    fn instant(bus: &mut Fake, access: Access) {
        let control = [CR, CR + CHANNEL, CR + 2 * CHANNEL].contains(&access.address);
        if control && access.value & CR_START != 0 {
            bus.set32(access.address, access.value & !CR_START);
        }
    }

    #[test]
    fn a_device_is_selected_with_the_enables_kept() {
        let mut bus = Fake::new();
        bus.set32(CSR + CHANNEL, 0x1405);
        assert!(present(&mut bus, 1));
        select(&mut bus, 1, 0, Clock::Mhz16);
        deselect(&mut bus, 1);
        select(&mut bus, 0, 1, Clock::Mhz8);
        assert!(bus.wrote(&[w32(0x0c00_6814, 0x04c5), w32(0x0c00_6814, 0x0405), w32(0x0c00_6800, 0x0130)]));
        assert!(!present(&mut bus, 0));
    }

    #[test]
    fn an_immediate_transfer_is_the_data_the_control_and_a_wait() {
        let mut bus = Fake::new();
        bus.on_write(instant);
        assert_eq!(transfer(&mut bus, 2, 0x1234_0000, 2, Direction::Both, 4), Ok(0x1234_0000));
        assert!(bus.wrote(&[w32(0x0c00_6838, 0x1234_0000), w32(0x0c00_6834, 0x19)]));
        let mut dead = Fake::new();
        assert_eq!(transfer(&mut dead, 0, 0, 4, Direction::Read, 3), Err(Stuck { register: CR, value: 0x31 }));
    }

    #[test]
    fn the_clock_is_read_by_its_address_and_four_bytes() {
        let mut bus = Fake::new();
        bus.on_write(instant);
        bus.reply(DATA, 0);
        bus.reply(DATA, 0x3000_0000);
        assert_eq!(read_clock(&mut bus, 4), Ok(0x3000_0000));
        assert!(bus.wrote(&[
            w32(0x0c00_6800, 0x0130),
            w32(0x0c00_6810, 0x2000_0000),
            w32(0x0c00_680c, 0x35),
            w32(0x0c00_6810, 0),
            w32(0x0c00_680c, 0x31),
            w32(0x0c00_6800, 0),
        ]));
        let mut dead = Fake::new();
        assert!(read_clock(&mut dead, 2).is_err());
        assert_eq!(dead.writes().last(), Some(&w32(0x0c00_6800, 0)), "the device is let go all the same");
    }

    #[test]
    fn a_card_read_starts_with_five_bytes() {
        assert_eq!(card::read(0), [0x52, 0, 0, 0, 0]);
        assert_eq!(card::read(0x0001_2345), [0x52, 0x00, 0x91, 0x02, 0x45]);
        assert_eq!(card::read(0x00ff_e07f), [0x52, 0x7f, 0xf0, 0x00, 0x7f]);
    }

    #[test]
    fn the_adapter_takes_a_byte_or_does_not() {
        let mut bus = Fake::new();
        bus.on_write(instant);
        bus.reply(DATA + CHANNEL, 0x0400_0000);
        assert_eq!(gecko::send(&mut bus, 1, b'A', 4), Ok(true));
        assert!(bus.wrote(&[w32(0x0c00_6814, 0x00d0), w32(0x0c00_6824, 0xb410_0000), w32(0x0c00_6820, 0x19), w32(0x0c00_6814, 0)]));
        bus.reply(DATA + CHANNEL, 0);
        assert_eq!(gecko::send(&mut bus, 1, b'A', 4), Ok(false), "nothing answers in the slot");
    }
}
