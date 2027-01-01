//! The memory map. Every address here is a physical one unless its name says otherwise. A
//! program reaches a physical address through one of the processor's two fixed segments: the
//! cached one for code and data in RDRAM, the uncached one for the devices.

/// The segment of the user's addresses, which go through the TLB.
pub const KUSEG: u32 = 0x0000_0000;
/// The cached segment: physical memory from zero, through the caches.
pub const KSEG0: u32 = 0x8000_0000;
/// The uncached segment: the same physical memory, past the caches. Devices are reached here.
pub const KSEG1: u32 = 0xa000_0000;
/// The supervisor's segment, which goes through the TLB.
pub const KSSEG: u32 = 0xc000_0000;
/// The kernel's mapped segment, which goes through the TLB.
pub const KSEG3: u32 = 0xe000_0000;
/// The bits of a fixed segment's address that are the physical address.
pub const PHYSICAL_MASK: u32 = 0x1fff_ffff;

/// The cached address of a physical one.
pub const fn kseg0(physical: u32) -> u32 {
    KSEG0 | (physical & PHYSICAL_MASK)
}

/// The uncached address of a physical one.
pub const fn kseg1(physical: u32) -> u32 {
    KSEG1 | (physical & PHYSICAL_MASK)
}

/// The physical address behind an address of either fixed segment, or `None` for an address that
/// goes through the TLB.
pub const fn physical(address: u32) -> Option<u32> {
    if address >> 29 == 4 || address >> 29 == 5 { Some(address & PHYSICAL_MASK) } else { None }
}

/// RDRAM, the console's memory.
pub const RDRAM: u32 = 0x0000_0000;
/// The size of RDRAM as the console ships: 4 MiB.
pub const RDRAM_SIZE: u32 = 0x40_0000;
/// The size of RDRAM with the Expansion Pak in: 8 MiB.
pub const RDRAM_SIZE_EXPANDED: u32 = 0x80_0000;
/// The registers of the RDRAM modules themselves, which the boot code sets up.
pub const RDRAM_REGISTERS: u32 = 0x03f0_0000;

/// The RSP's data memory.
pub const SP_DMEM: u32 = 0x0400_0000;
/// The RSP's instruction memory.
pub const SP_IMEM: u32 = 0x0400_1000;
/// The size of each of the RSP's two memories.
pub const SP_MEMORY_SIZE: u32 = 0x1000;
/// The RSP's registers.
pub const SP: u32 = 0x0404_0000;
/// The RSP's program counter and its self test.
pub const SP_PC: u32 = 0x0408_0000;
/// The RDP's command registers.
pub const DP: u32 = 0x0410_0000;
/// The RDP's span registers, for testing the chip.
pub const DP_SPAN: u32 = 0x0420_0000;
/// The MIPS interface: the interrupt controller.
pub const MI: u32 = 0x0430_0000;
/// The video interface.
pub const VI: u32 = 0x0440_0000;
/// The audio interface.
pub const AI: u32 = 0x0450_0000;
/// The peripheral interface: the cartridge's bus.
pub const PI: u32 = 0x0460_0000;
/// The RDRAM interface.
pub const RI: u32 = 0x0470_0000;
/// The serial interface: the way to the PIF.
pub const SI: u32 = 0x0480_0000;

/// The disk drive's registers: the peripheral interface's second domain.
pub const DISK_REGISTERS: u32 = 0x0500_0000;
/// The disk drive's own ROM: the first domain.
pub const DISK_ROM: u32 = 0x0600_0000;
/// The cartridge's save memory: the second domain.
pub const CARTRIDGE_SAVE: u32 = 0x0800_0000;
/// The cartridge's ROM: the first domain.
pub const CARTRIDGE: u32 = 0x1000_0000;
/// The size of the cartridge's part of the map, up to the PIF.
pub const CARTRIDGE_SIZE: u32 = 0x0fc0_0000;
/// The PIF's ROM, which a program cannot read once the console has started.
pub const PIF_ROM: u32 = 0x1fc0_0000;
/// The PIF's RAM: the 64 bytes a program speaks to the PIF through.
pub const PIF_RAM: u32 = 0x1fc0_07c0;
/// The size of the PIF's RAM.
pub const PIF_RAM_SIZE: u32 = 0x40;

/// The cartridge's header, as offsets into the ROM.
pub mod header {
    /// The first word of a ROM in the cartridge's own byte order.
    pub const MAGIC: u32 = 0x8037_1240;
    /// The settings of the peripheral interface for the cartridge, in the first word's low bytes.
    pub const PI_SETTINGS: u32 = 0x00;
    /// The clock rate the program asks for.
    pub const CLOCK_RATE: u32 = 0x04;
    /// The address the program is entered at.
    pub const ENTRY: u32 = 0x08;
    /// The checksum of the program: two words.
    pub const CHECKSUM: u32 = 0x10;
    /// The title, 20 bytes padded with spaces.
    pub const TITLE: u32 = 0x20;
    /// The length of the title.
    pub const TITLE_LENGTH: u32 = 0x14;
    /// The four letters of the game's code.
    pub const GAME_CODE: u32 = 0x3b;
    /// The version of the ROM.
    pub const VERSION: u32 = 0x3f;
    /// The size of the header: the boot code starts here.
    pub const SIZE: u32 = 0x40;
    /// Where the program starts in the ROM: the end of the boot code.
    pub const PROGRAM: u32 = 0x1000;
}

/// The development cartridge's text port, which this repository's machine shows as the console's
/// text. It sits in the cartridge's part of the map.
pub mod viewer {
    /// A write of a length here prints that many bytes of the buffer.
    pub const LENGTH: u32 = 0x13ff_0014;
    /// The buffer the text is written to first.
    pub const BUFFER: u32 = 0x13ff_0020;
}

/// The VR4300's clock, in cycles a second.
pub const CPU_CLOCK: u32 = 93_750_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_segments_fold_to_the_same_physical_address() {
        assert_eq!(kseg0(VI), 0x8440_0000);
        assert_eq!(kseg1(VI), 0xa440_0000);
        assert_eq!(physical(0x8000_0400), Some(0x400));
        assert_eq!(physical(0xbfc0_07c0), Some(PIF_RAM));
        assert_eq!(physical(0x0000_0400), None);
        assert_eq!(physical(0xc000_0000), None);
    }

    #[test]
    fn the_cartridge_ends_where_the_pif_starts() {
        assert_eq!(CARTRIDGE + CARTRIDGE_SIZE, PIF_ROM);
        assert_eq!(PIF_RAM + PIF_RAM_SIZE, PIF_ROM + 0x800);
    }
}
