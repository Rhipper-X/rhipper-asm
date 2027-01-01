//! The memory map. The SH-4 splits its 4 GiB into five areas: `P0` to `P3` all reach the same
//! 512 MiB of physical space (`P1` through the cache, `P2` past it, `P0` and `P3` through the MMU
//! when it is on), and `P4` holds the processor's own registers and the store queues.
//!
//! The places below are physical addresses unless they say otherwise; [`p1`] and [`p2`] give the
//! address a program uses.

/// The user's area, 2 GiB: cached, and translated when the MMU is on.
pub const P0: u32 = 0x0000_0000;
/// The cached area a program runs in: never translated.
pub const P1: u32 = 0x8000_0000;
/// The uncached area, for the registers of devices: never translated.
pub const P2: u32 = 0xa000_0000;
/// The kernel's translated area.
pub const P3: u32 = 0xc000_0000;
/// The processor's own area: the store queues and the on-chip registers.
pub const P4: u32 = 0xe000_0000;
/// The bits of an address in `P0` to `P3` that are its physical address.
pub const PHYSICAL_MASK: u32 = 0x1fff_ffff;

/// The physical address an address of `P0` to `P3` reaches.
pub const fn physical(address: u32) -> u32 {
    address & PHYSICAL_MASK
}

/// The cached address of a physical one.
pub const fn p1(address: u32) -> u32 {
    P1 | physical(address)
}

/// The uncached address of a physical one.
pub const fn p2(address: u32) -> u32 {
    P2 | physical(address)
}

/// The boot ROM, 2 MiB.
pub const BOOT_ROM: u32 = 0x0000_0000;
/// The size of the boot ROM.
pub const BOOT_ROM_SIZE: u32 = 0x20_0000;
/// The flash memory with the console's settings, 128 KiB.
pub const FLASH: u32 = 0x0020_0000;
/// The size of the flash memory.
pub const FLASH_SIZE: u32 = 0x2_0000;

/// The registers of Holly, the system chip.
pub const HOLLY: u32 = 0x005f_0000;
/// The size of Holly's register space.
pub const HOLLY_SIZE: u32 = 0x1_0000;
/// The system bus controller's registers: the DMA to the tile accelerator and the interrupts.
pub const SYSTEM_BUS: u32 = 0x005f_6800;
/// The Maple bus's registers.
pub const MAPLE: u32 = 0x005f_6c00;
/// The GD-ROM drive's task file.
pub const GD_ROM: u32 = 0x005f_7000;
/// The G1 bus's registers: the drive's DMA.
pub const G1: u32 = 0x005f_7400;
/// The G2 bus's registers: the DMA of the sound chip and the expansion port.
pub const G2: u32 = 0x005f_7800;
/// The registers of the DMA into the video chip.
pub const PVR_DMA: u32 = 0x005f_7c00;
/// The video chip's core registers, the tile accelerator's among them.
pub const PVR: u32 = 0x005f_8000;
/// The modem.
pub const MODEM: u32 = 0x0060_0000;
/// The sound chip's registers.
pub const AICA: u32 = 0x0070_0000;
/// The real-time clock, which the sound chip keeps.
pub const RTC: u32 = 0x0071_0000;
/// Sound RAM, 2 MiB: the memory of the sound chip's ARM, which sees it at zero.
pub const SOUND_RAM: u32 = 0x0080_0000;
/// The size of sound RAM.
pub const SOUND_RAM_SIZE: u32 = 0x20_0000;

/// Video RAM as the renderer reads its textures: two 4 MiB halves, a word from each by turns.
pub const VRAM_64: u32 = 0x0400_0000;
/// Video RAM end to end: where a frame buffer, the object lists and the region array are.
pub const VRAM_32: u32 = 0x0500_0000;
/// The size of video RAM, 8 MiB, in either view.
pub const VRAM_SIZE: u32 = 0x80_0000;

/// Main RAM, 16 MiB.
pub const RAM: u32 = 0x0c00_0000;
/// The size of main RAM.
pub const RAM_SIZE: u32 = 0x100_0000;
/// The three more places the same main RAM shows at.
pub const RAM_MIRRORS: [u32; 3] = [0x0d00_0000, 0x0e00_0000, 0x0f00_0000];

/// The tile accelerator's input for polygons: a command goes in 32 bytes at a time.
pub const TA_POLYGON: u32 = 0x1000_0000;
/// The tile accelerator's input for the YUV converter.
pub const TA_YUV: u32 = 0x1080_0000;
/// The tile accelerator's direct path to the textures of video RAM.
pub const TA_TEXTURE: u32 = 0x1100_0000;
/// The expansion port's devices.
pub const EXPANSION: u32 = 0x1400_0000;

/// The store queues, in `P4`: two 32-byte buffers a prefetch sends out whole.
pub const STORE_QUEUES: u32 = 0xe000_0000;
/// The size of the store queues' area.
pub const STORE_QUEUES_SIZE: u32 = 0x400_0000;
/// The SH-4's on-chip registers, the last 16 MiB of `P4`.
pub const CONTROL_REGISTERS: u32 = 0xff00_0000;
/// The size of the on-chip registers' area.
pub const CONTROL_REGISTERS_SIZE: u32 = 0x100_0000;

/// The `P1` address the boot ROM loads a disc's program at and enters it.
pub const BOOT_PROGRAM: u32 = 0x8c01_0000;

/// The store queue address that sends 32 bytes to the physical address `to`.
pub const fn store_queue(to: u32) -> u32 {
    STORE_QUEUES | (to & 0x03ff_ffe0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo;

    #[test]
    fn the_areas_fold_onto_one_physical_space() {
        assert_eq!(physical(0x8c01_0000), 0x0c01_0000);
        assert_eq!(physical(0xa05f_8000), PVR);
        assert_eq!(p1(RAM), 0x8c00_0000);
        assert_eq!(p2(VRAM_32), 0xa500_0000);
        assert_eq!(store_queue(TA_POLYGON), 0xe000_0000);
        assert_eq!(store_queue(TA_TEXTURE | 0x1234), 0xe100_1220);
    }

    #[test]
    fn the_map_agrees_with_the_loader() {
        let format = repo::FORMAT;
        assert_eq!(repo::constant(format, "RAM"), u64::from(p1(RAM)));
        assert_eq!(repo::constant(format, "RAM_SIZE"), u64::from(RAM_SIZE));
        assert_eq!(repo::constant(format, "BASE"), u64::from(BOOT_PROGRAM));
        assert_eq!(repo::constant(format, "BOOT_ROM"), u64::from(p2(BOOT_ROM)));
        assert_eq!(repo::constant(format, "BOOT_ROM_SIZE"), u64::from(BOOT_ROM_SIZE));
        assert_eq!(repo::constant(format, "HOLLY"), u64::from(p2(HOLLY)));
        assert_eq!(repo::constant(format, "HOLLY_SIZE"), u64::from(HOLLY_SIZE));
        assert_eq!(repo::constant(format, "STORE_QUEUES"), u64::from(STORE_QUEUES));
        assert_eq!(repo::constant(format, "STORE_QUEUES_SIZE"), u64::from(STORE_QUEUES_SIZE));
        assert_eq!(repo::constant(format, "CONTROL_REGISTERS"), u64::from(CONTROL_REGISTERS));
        assert_eq!(repo::constant(format, "CONTROL_REGISTERS_SIZE"), u64::from(CONTROL_REGISTERS_SIZE));
    }

    #[test]
    fn the_map_agrees_with_the_machine() {
        let platform = repo::PLATFORM;
        assert_eq!(repo::constant(platform, "RAM"), u64::from(p1(RAM)));
        assert_eq!(repo::constant(platform, "VRAM"), u64::from(p2(VRAM_32)));
        assert_eq!(repo::constant(platform, "VRAM_SIZE"), u64::from(VRAM_SIZE));
        assert_eq!(repo::constant(platform, "HOLLY"), u64::from(SYSTEM_BUS));
        assert_eq!(repo::constant(platform, "AICA"), u64::from(AICA));
        assert_eq!(repo::constant(platform, "RTC"), u64::from(RTC));
        for (name, start) in [("gd-rom", GD_ROM), ("g1", G1), ("g2", G2), ("pvr-dma", PVR_DMA), ("pvr", PVR)] {
            assert_eq!(repo::block(platform, name), u64::from(start), "{name}");
        }
        // The machine's video RAM shows at the same two other places.
        assert!(platform.contains("mirrors: &[0x0500_0000, 0x8500_0000]"));
        assert_eq!((VRAM_32, p1(VRAM_32)), (0x0500_0000, 0x8500_0000));
    }

    #[test]
    fn the_fixture_is_linked_where_the_boot_rom_loads_it() {
        let elf = repo::HELLO_ELF;
        assert_eq!(&elf[..4], b"\x7fELF");
        assert_eq!(u32::from_le_bytes([elf[0x18], elf[0x19], elf[0x1a], elf[0x1b]]), BOOT_PROGRAM);
    }
}
