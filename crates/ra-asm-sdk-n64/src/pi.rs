//! The peripheral interface: the cartridge's bus. It copies between the cartridge and RDRAM by
//! itself once it has two addresses and a length, and raises its interrupt when the copy ends.
//! The cartridge can also be read a word at a time through the map, which is slow.

use crate::bus::{Bus, Stuck, wait_clear};
use crate::map::PI;

/// The address in RDRAM of a transfer.
pub const RAM_ADDRESS: u32 = PI;
/// The address on the cartridge's bus of a transfer.
pub const CARTRIDGE_ADDRESS: u32 = PI + 0x04;
/// A write of a length less one starts a transfer from RDRAM to the cartridge.
pub const TO_CARTRIDGE_LENGTH: u32 = PI + 0x08;
/// A write of a length less one starts a transfer from the cartridge to RDRAM.
pub const TO_RAM_LENGTH: u32 = PI + 0x0c;
/// The status, and where the interface is reset and its interrupt lowered.
pub const STATUS: u32 = PI + 0x10;
/// The first domain's latch time.
pub const DOMAIN1_LATCH: u32 = PI + 0x14;
/// The first domain's pulse width.
pub const DOMAIN1_PULSE: u32 = PI + 0x18;
/// The first domain's page size.
pub const DOMAIN1_PAGE: u32 = PI + 0x1c;
/// The first domain's release time.
pub const DOMAIN1_RELEASE: u32 = PI + 0x20;
/// The second domain's latch time.
pub const DOMAIN2_LATCH: u32 = PI + 0x24;
/// The second domain's pulse width.
pub const DOMAIN2_PULSE: u32 = PI + 0x28;
/// The second domain's page size.
pub const DOMAIN2_PAGE: u32 = PI + 0x2c;
/// The second domain's release time.
pub const DOMAIN2_RELEASE: u32 = PI + 0x30;

/// The bits of an address the RDRAM address register keeps: an even address.
pub const RAM_ADDRESS_MASK: u32 = 0x00ff_fffe;
/// The bits of a length register.
pub const LENGTH_MASK: u32 = 0x00ff_ffff;

flags! {
    /// What a read of the status register holds.
    Status: u32 {
        /// A transfer runs.
        DMA_BUSY = 1 << 0;
        /// A single word is on its way to or from the cartridge.
        IO_BUSY = 1 << 1;
        /// A transfer failed.
        DMA_ERROR = 1 << 2;
        /// A transfer ended: the interrupt line is raised.
        INTERRUPT = 1 << 3;
    }
}

flags! {
    /// What a write of the status register does.
    StatusWrite: u32 {
        /// Stops a transfer and resets the interface.
        RESET = 1 << 0;
        /// Lowers the interrupt line.
        CLEAR_INTERRUPT = 1 << 1;
    }
}

/// The status.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read(STATUS))
}

/// Waits until no transfer and no single word is under way, for at most `limit` reads of the
/// status.
pub fn wait(bus: &mut impl Bus, limit: u32) -> Result<(), Stuck> {
    wait_clear(bus, STATUS, Status::DMA_BUSY.0 | Status::IO_BUSY.0, limit).map(|_| ())
}

/// Starts a copy of `length` bytes from `cartridge`, an address of the cartridge's bus, to
/// `ram`, a physical address in RDRAM. The interface must be free.
pub fn start_read(bus: &mut impl Bus, cartridge: u32, ram: u32, length: u32) {
    bus.write(RAM_ADDRESS, ram & RAM_ADDRESS_MASK);
    bus.write(CARTRIDGE_ADDRESS, cartridge);
    bus.write(TO_RAM_LENGTH, length.wrapping_sub(1) & LENGTH_MASK);
}

/// Starts a copy of `length` bytes from `ram` to `cartridge`, which a cartridge's save memory
/// takes. The interface must be free.
pub fn start_write(bus: &mut impl Bus, cartridge: u32, ram: u32, length: u32) {
    bus.write(RAM_ADDRESS, ram & RAM_ADDRESS_MASK);
    bus.write(CARTRIDGE_ADDRESS, cartridge);
    bus.write(TO_CARTRIDGE_LENGTH, length.wrapping_sub(1) & LENGTH_MASK);
}

/// Lowers the interface's interrupt line.
pub fn acknowledge(bus: &mut impl Bus) {
    bus.write(STATUS, StatusWrite::CLEAR_INTERRUPT.0);
}

/// Copies `length` bytes from the cartridge to RDRAM and waits for the copy to end: waits for
/// the interface, starts the copy, waits again and lowers the interrupt. Each wait reads the
/// status at most `limit` times.
pub fn read(bus: &mut impl Bus, cartridge: u32, ram: u32, length: u32, limit: u32) -> Result<(), Stuck> {
    wait(bus, limit)?;
    start_read(bus, cartridge, ram, length);
    wait(bus, limit)?;
    acknowledge(bus);
    Ok(())
}

/// One word of the cartridge's bus, read through the map once the interface is free.
pub fn read_word(bus: &mut impl Bus, cartridge: u32, limit: u32) -> Result<u32, Stuck> {
    wait(bus, limit)?;
    Ok(bus.read(cartridge))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Fake};
    use crate::map::CARTRIDGE;

    #[test]
    fn a_read_waits_starts_waits_and_lowers_the_interrupt() {
        let mut bus = Fake::new();
        // Busy with a single word first, then free; the copy is busy twice, then done.
        for value in [2, 0, 1, 1, 8] {
            bus.reply(STATUS, value);
        }
        assert_eq!(read(&mut bus, CARTRIDGE + 0x1000, 0x8000_0400, 0x10_0000, 100), Ok(()));
        assert_eq!(
            bus.log(),
            [
                Access::Read(0x0460_0010, 2),
                Access::Read(0x0460_0010, 0),
                Access::Write(0x0460_0000, 0x0000_0400),
                Access::Write(0x0460_0004, 0x1000_1000),
                Access::Write(0x0460_000c, 0x000f_ffff),
                Access::Read(0x0460_0010, 1),
                Access::Read(0x0460_0010, 1),
                Access::Read(0x0460_0010, 8),
                Access::Write(0x0460_0010, 2),
            ]
        );
    }

    #[test]
    fn a_copy_that_never_ends_is_reported_with_the_status_it_hung_at() {
        let mut bus = Fake::new();
        bus.on_write(|bus, address, _| {
            if address == TO_RAM_LENGTH {
                bus.set(STATUS, 1);
            }
        });
        assert_eq!(read(&mut bus, CARTRIDGE, 0, 8, 5), Err(Stuck { register: STATUS, value: 1 }));
        assert_eq!(bus.reads(STATUS), 6);
    }

    #[test]
    fn a_write_to_the_cartridge_uses_the_other_length_register() {
        let mut bus = Fake::new();
        start_write(&mut bus, 0x0800_0000, 0x2001, 0x8000);
        assert!(bus.wrote(&[(0x0460_0000, 0x2000), (0x0460_0004, 0x0800_0000), (0x0460_0008, 0x7fff)]));
    }

    #[test]
    fn a_word_of_the_cartridge_reads_through_the_map() {
        let mut bus = Fake::new();
        bus.set(CARTRIDGE, 0x8037_1240);
        assert_eq!(read_word(&mut bus, CARTRIDGE, 4), Ok(0x8037_1240));
    }
}
