//! The DMA: seven channels that move words between the RAM and a device while the processor
//! waits. Each has an address, a block register and a control; two registers more say which
//! channels may run and which raise the DMA's interrupt when they end.

use crate::bus::{self, Bus, Stuck};
use crate::map::DMA;

/// The macroblock decoder's input: its commands and their data.
pub const MDEC_IN: u32 = 0;
/// The macroblock decoder's output: the pixels.
pub const MDEC_OUT: u32 = 1;
/// The GPU: a list of packets, or blocks of words to or from the video memory.
pub const GPU: u32 = 2;
/// The CD-ROM controller: a sector's data.
pub const CDROM: u32 = 3;
/// The sound unit: its memory.
pub const SPU: u32 = 4;
/// The parallel port.
pub const PIO: u32 = 5;
/// The ordering table's clear, which has no device: it writes a list's empty nodes.
pub const OTC: u32 = 6;
/// How many channels there are.
pub const CHANNELS: u32 = 7;

/// Channel `n`'s address in the RAM: 24 bits.
pub const fn address(n: u32) -> u32 {
    DMA + n * 0x10
}

/// Channel `n`'s block register: the words of a burst, or a block's words below the count of
/// blocks.
pub const fn block(n: u32) -> u32 {
    DMA + n * 0x10 + 0x04
}

/// Channel `n`'s control.
pub const fn control(n: u32) -> u32 {
    DMA + n * 0x10 + 0x08
}

/// The control register: each channel's priority in three bits and its enable above them.
pub const DPCR: u32 = DMA + 0x70;
/// The interrupt register.
pub const DICR: u32 = DMA + 0x74;

/// What [`DPCR`] holds at power on: each channel at its own number's priority, none enabled.
pub const DPCR_RESET: u32 = 0x0765_4321;

/// The bit of [`DPCR`] that lets channel `n` run.
pub const fn enable_bit(n: u32) -> u32 {
    1 << (n * 4 + 3)
}

flags! {
    /// A channel's control.
    Control: u32 {
        /// The words go from the RAM to the device; clear, to the RAM.
        FROM_RAM = 1 << 0;
        /// The address steps back a word at a time; clear, forward.
        BACKWARD = 1 << 1;
        /// A burst gives the bus back to the processor between windows of its words.
        CHOPPED = 1 << 8;
        /// The mode: two bits. Zero is a burst, all the words at once.
        MODE = 3 << 9;
        /// The mode in which the device asks for each block.
        BLOCKS = 1 << 9;
        /// The mode in which the channel follows a linked list in the RAM: the GPU's.
        LIST = 2 << 9;
        /// The words of a chopped burst's window, as a power of two: three bits.
        CHOP_WORDS = 7 << 16;
        /// The processor's cycles between two windows, as a power of two: three bits.
        CHOP_CYCLES = 7 << 20;
        /// The channel is started, and reads back set until its transfer ends.
        START = 1 << 24;
        /// A burst goes now, without waiting for its device to ask.
        TRIGGER = 1 << 28;
    }
}

impl Control {
    /// A burst from the RAM to the device, started now.
    pub const BURST_FROM_RAM: Self = Self(Self::FROM_RAM.0 | Self::START.0 | Self::TRIGGER.0);
    /// A burst from the device to the RAM, started now.
    pub const BURST_TO_RAM: Self = Self(Self::START.0 | Self::TRIGGER.0);
    /// Blocks from the RAM to the device, as it asks for them.
    pub const BLOCKS_FROM_RAM: Self = Self(Self::FROM_RAM.0 | Self::BLOCKS.0 | Self::START.0);
    /// Blocks from the device to the RAM.
    pub const BLOCKS_TO_RAM: Self = Self(Self::BLOCKS.0 | Self::START.0);
    /// The GPU's linked list.
    pub const GPU_LIST: Self = Self(Self::FROM_RAM.0 | Self::LIST.0 | Self::START.0);
    /// The ordering table's clear: a burst backward to the RAM.
    pub const CLEAR_TABLE: Self = Self(Self::BACKWARD.0 | Self::START.0 | Self::TRIGGER.0);
}

flags! {
    /// The interrupt register.
    Interrupt: u32 {
        /// Raises the interrupt whatever the channels say.
        FORCE = 1 << 15;
        /// The channels whose end sets their flag: seven bits, channel 0 the lowest.
        ENABLES = 0x7f << 16;
        /// The flags raise the DMA's interrupt line.
        MASTER_ENABLE = 1 << 23;
        /// The channels that ended: seven bits. A one written lowers a flag.
        FLAGS = 0x7f << 24;
        /// A flag is set and the master enable is on, or the interrupt is forced. Read only.
        MASTER_FLAG = 1 << 31;
    }
}

/// The bit of [`DICR`] that lets channel `n`'s end set its flag.
pub const fn interrupt_enable(n: u32) -> u32 {
    1 << (16 + n)
}

/// The bit of [`DICR`] that is channel `n`'s flag.
pub const fn interrupt_flag(n: u32) -> u32 {
    1 << (24 + n)
}

/// The block register of `blocks` blocks of `words` words each.
pub const fn blocks(words: u32, blocks: u32) -> u32 {
    (blocks << 16) | (words & 0xffff)
}

/// The header of a node of the GPU's list: the packet's `words` after it, and the next node's
/// address.
pub const fn node(next: u32, words: u8) -> u32 {
    ((words as u32) << 24) | (next & 0x00ff_ffff)
}

/// The next-node address that ends a list.
pub const LIST_END: u32 = 0x00ff_ffff;

/// Lets channel `n` run; the others stay as they are.
pub fn enable(bus: &mut impl Bus, n: u32) {
    let value = bus.read32(DPCR);
    bus.write32(DPCR, value | enable_bit(n));
}

/// Holds channel `n` back.
pub fn disable(bus: &mut impl Bus, n: u32) {
    let value = bus.read32(DPCR);
    bus.write32(DPCR, value & !enable_bit(n));
}

/// Starts channel `n` at `address` with this block register and control.
pub fn start(bus: &mut impl Bus, n: u32, at: u32, block_register: u32, how: Control) {
    bus.write32(address(n), at & 0x00ff_ffff);
    bus.write32(block(n), block_register);
    bus.write32(control(n), how.0);
}

/// Whether channel `n`'s transfer is still under way.
pub fn busy(bus: &mut impl Bus, n: u32) -> bool {
    bus.read32(control(n)) & Control::START.0 != 0
}

/// Waits for channel `n`'s transfer to end, for at most `limit` reads of its control.
pub fn wait(bus: &mut impl Bus, n: u32, limit: u32) -> Result<(), Stuck> {
    bus::wait_clear(bus, control(n), Control::START.0, limit).map(|_| ())
}

/// Writes an empty ordering table of `entries` words whose highest entry is at `last`: each
/// entry points at the one below it, and the lowest ends the list. A list is sent from the
/// highest entry.
pub fn clear_table(bus: &mut impl Bus, last: u32, entries: u32) {
    start(bus, OTC, last, entries, Control::CLEAR_TABLE);
}

/// Sends the GPU the list that starts at the node at `first`. The GPU must have been told to
/// take its words from the DMA ([`crate::gpu::gp1::dma_direction`]).
pub fn send_list(bus: &mut impl Bus, first: u32) {
    start(bus, GPU, first, 0, Control::GPU_LIST);
}

/// Lowers channel `n`'s interrupt flag and keeps the enables as they are.
pub fn acknowledge(bus: &mut impl Bus, n: u32) {
    let value = bus.read32(DICR);
    bus.write32(DICR, (value & (Interrupt::ENABLES.0 | Interrupt::MASTER_ENABLE.0)) | interrupt_flag(n));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_channel_s_registers_are_sixteen_bytes_apart() {
        assert_eq!((address(GPU), block(GPU), control(GPU)), (0x1f80_10a0, 0x1f80_10a4, 0x1f80_10a8));
        assert_eq!((DPCR, DICR), (0x1f80_10f0, 0x1f80_10f4));
        assert_eq!(enable_bit(OTC), 0x0800_0000);
        assert_eq!(Control::GPU_LIST.0, 0x0100_0401);
        assert_eq!(Control::CLEAR_TABLE.0, 0x1100_0002);
        assert_eq!(Control::BLOCKS_FROM_RAM.0, 0x0100_0201);
        assert_eq!(node(0x8001_2340, 3), 0x0301_2340);
    }

    #[test]
    fn a_start_writes_the_address_the_block_and_the_control_last() {
        let mut bus = Fake::new();
        bus.set(DPCR, DPCR_RESET);
        enable(&mut bus, OTC);
        clear_table(&mut bus, 0x8001_00fc, 64);
        assert!(bus.wrote(&[(DPCR, 0x0f65_4321), (address(OTC), 0x01_00fc), (block(OTC), 64), (control(OTC), 0x1100_0002)]));
        bus.set(control(OTC), 0);
        assert_eq!(wait(&mut bus, OTC, 4), Ok(()));
        bus.set(control(GPU), Control::START.0);
        assert!(busy(&mut bus, GPU));
        assert!(wait(&mut bus, GPU, 4).is_err());
    }
}
