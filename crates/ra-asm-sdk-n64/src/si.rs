//! The serial interface: the way to the PIF. It copies the 64 bytes of a command block from
//! RDRAM into the PIF's RAM, and the PIF's RAM back into RDRAM. The copy back is when the PIF
//! runs the block's requests, so the answers are in what comes back. The block itself is in
//! [`crate::joybus`].

use crate::bus::{Bus, Stuck, wait_clear};
use crate::joybus::{Block, Controller, PORTS};
use crate::map::{PIF_RAM, SI};

/// The address in RDRAM of the 64 bytes.
pub const RAM_ADDRESS: u32 = SI;
/// A write starts the copy of the PIF's RAM into RDRAM, the block's requests run first.
pub const READ_PIF: u32 = SI + 0x04;
/// A write of a word goes to the PIF's RAM four bytes at a time; rarely used.
pub const WRITE_PIF_WORD: u32 = SI + 0x08;
/// A write starts the copy of RDRAM into the PIF's RAM.
pub const WRITE_PIF: u32 = SI + 0x10;
/// A read of the PIF's RAM four bytes at a time; rarely used.
pub const READ_PIF_WORD: u32 = SI + 0x14;
/// The status; any write lowers the interrupt.
pub const STATUS: u32 = SI + 0x18;

/// The bits of an address the RDRAM address register keeps.
pub const RAM_ADDRESS_MASK: u32 = 0x00ff_ffff;

flags! {
    /// The status register.
    Status: u32 {
        /// A copy runs.
        DMA_BUSY = 1 << 0;
        /// A single word is on its way.
        IO_BUSY = 1 << 1;
        /// A read is waiting.
        READ_PENDING = 1 << 2;
        /// A copy was started while one ran.
        DMA_ERROR = 1 << 3;
        /// A copy ended: the interrupt line is raised.
        INTERRUPT = 1 << 12;
    }
}

/// The status.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read(STATUS))
}

/// Waits until no copy and no single word is under way, for at most `limit` reads of the status.
pub fn wait(bus: &mut impl Bus, limit: u32) -> Result<(), Stuck> {
    wait_clear(bus, STATUS, Status::DMA_BUSY.0 | Status::IO_BUSY.0, limit).map(|_| ())
}

/// Lowers the interface's interrupt line.
pub fn acknowledge(bus: &mut impl Bus) {
    bus.write(STATUS, 0);
}

/// Starts the copy of the 64 bytes at `ram`, a physical address in RDRAM, into the PIF's RAM.
pub fn start_write(bus: &mut impl Bus, ram: u32) {
    bus.write(RAM_ADDRESS, ram & RAM_ADDRESS_MASK);
    bus.write(WRITE_PIF, PIF_RAM);
}

/// Starts the copy of the PIF's RAM to the 64 bytes at `ram`; the PIF runs its block first.
pub fn start_read(bus: &mut impl Bus, ram: u32) {
    bus.write(RAM_ADDRESS, ram & RAM_ADDRESS_MASK);
    bus.write(READ_PIF, PIF_RAM);
}

/// Hands `block` to the PIF and takes its answers back into it. `ram` is the physical address
/// of 64 bytes of RDRAM the caller sets aside, eight-byte aligned; the block goes through them.
/// Each wait reads the status at most `limit` times.
pub fn exchange(bus: &mut impl Bus, ram: u32, block: &mut Block, limit: u32) -> Result<(), Stuck> {
    let ram = ram & RAM_ADDRESS_MASK;
    wait(bus, limit)?;
    for (index, at) in (ram..).step_by(4).take(16).enumerate() {
        bus.write(at, block.word(index));
    }
    start_write(bus, ram);
    wait(bus, limit)?;
    acknowledge(bus);
    start_read(bus, ram);
    wait(bus, limit)?;
    acknowledge(bus);
    for (index, at) in (ram..).step_by(4).take(16).enumerate() {
        block.set_word(index, bus.read(at));
    }
    Ok(())
}

/// Reads the four controllers: `None` for a port nothing answered on.
pub fn read_controllers(bus: &mut impl Bus, ram: u32, limit: u32) -> Result<[Option<Controller>; PORTS], Stuck> {
    let mut block = Block::read_controllers();
    exchange(bus, ram, &mut block, limit)?;
    Ok(block.controllers())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Fake};
    use crate::joybus::{Buttons, NO_DEVICE};

    const BUFFER: u32 = 0x0000_1000;

    /// A PIF with a controller on the first port only: it keeps what is copied in, and on the
    /// copy back answers the first request and marks the others unanswered.
    fn pif(bus: &mut Fake, address: u32, _value: u32) {
        let ram = bus.get(RAM_ADDRESS);
        let mut bytes = [0; 64];
        if address == WRITE_PIF {
            bus.bytes(ram, &mut bytes);
            bus.load(PIF_RAM, &bytes);
        } else if address == READ_PIF {
            bus.bytes(PIF_RAM, &mut bytes);
            if bytes[63] & 1 != 0 {
                bytes[3..7].copy_from_slice(&[0x80, 0x10, 0x7f, 0x81]);
                for port in 1..4 {
                    bytes[port * 7 + 1] |= NO_DEVICE;
                }
                bytes[63] = 0;
            }
            bus.load(ram, &bytes);
        }
    }

    #[test]
    fn a_block_goes_to_the_pif_and_its_answers_come_back() {
        let mut bus = Fake::new();
        bus.on_write(pif);
        let pads = read_controllers(&mut bus, BUFFER, 10).unwrap();
        assert_eq!(pads[0], Some(Controller { buttons: Buttons::A | Buttons::R, x: 127, y: -127 }));
        assert_eq!(pads[1..], [None; 3]);

        let sent = Block::read_controllers();
        let log = bus.log();
        assert_eq!(log[0], Access::Read(STATUS, 0));
        for index in 0..16 {
            assert_eq!(log[1 + index], Access::Write(BUFFER + 4 * index as u32, sent.word(index)));
        }
        assert_eq!(
            log[17..26],
            [
                Access::Write(0x0480_0000, BUFFER),
                Access::Write(0x0480_0010, 0x1fc0_07c0),
                Access::Read(0x0480_0018, 0),
                Access::Write(0x0480_0018, 0),
                Access::Write(0x0480_0000, BUFFER),
                Access::Write(0x0480_0004, 0x1fc0_07c0),
                Access::Read(0x0480_0018, 0),
                Access::Write(0x0480_0018, 0),
                Access::Read(BUFFER, 0x0104_0180),
            ]
        );
        assert_eq!(log.len(), 17 + 8 + 16);
    }

    #[test]
    fn a_busy_interface_is_waited_for_and_a_stuck_one_reported() {
        let mut bus = Fake::new();
        bus.reply(STATUS, 1);
        bus.reply(STATUS, 2);
        let mut block = Block::default();
        assert_eq!(exchange(&mut bus, BUFFER, &mut block, 10), Ok(()));
        assert_eq!(bus.reads(STATUS), 5);

        let mut bus = Fake::new();
        bus.set(STATUS, 1);
        assert_eq!(exchange(&mut bus, BUFFER, &mut block, 3), Err(Stuck { register: STATUS, value: 1 }));
        assert!(bus.wrote(&[]), "nothing is written while the interface is busy");
    }

    #[test]
    fn an_address_of_the_cached_segment_is_folded_to_rdram_s() {
        let mut bus = Fake::new();
        start_write(&mut bus, 0x8012_3450);
        assert!(bus.wrote(&[(RAM_ADDRESS, 0x0012_3450), (WRITE_PIF, PIF_RAM)]));
    }
}
