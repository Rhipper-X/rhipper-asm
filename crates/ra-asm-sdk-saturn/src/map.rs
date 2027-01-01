//! The memory map, as physical addresses. The SH-2 sees each of them twice: as it is, through
//! its cache, and with [`CACHE_THROUGH`] added, past the cache. A device is always reached past
//! the cache.

/// The boot ROM.
pub const BOOT_ROM: u32 = 0x0000_0000;
/// The bytes of the boot ROM.
pub const BOOT_ROM_SIZE: u32 = 0x0008_0000;
/// The system manager's registers.
pub const SMPC: u32 = 0x0010_0000;
/// The backup memory inside the console.
pub const BACKUP_RAM: u32 = 0x0018_0000;
/// The low work RAM.
pub const LOW_RAM: u32 = 0x0020_0000;
/// The bytes of the low work RAM.
pub const LOW_RAM_SIZE: u32 = 0x0010_0000;
/// A 16-bit write here raises the input capture of the slave processor's free-running timer:
/// how the master calls the slave.
pub const SLAVE_CAPTURE: u32 = 0x0100_0000;
/// A 16-bit write here raises the input capture of the master processor's free-running timer:
/// how the slave calls the master.
pub const MASTER_CAPTURE: u32 = 0x0180_0000;
/// The cartridge slot's first area.
pub const CARTRIDGE: u32 = 0x0200_0000;
/// The CD block's registers.
pub const CD_BLOCK: u32 = 0x0589_0000;
/// The sound memory: the 68000's memory.
pub const SOUND_RAM: u32 = 0x05a0_0000;
/// The bytes of the sound memory.
pub const SOUND_RAM_SIZE: u32 = 0x0008_0000;
/// The sound chip's registers.
pub const SCSP: u32 = 0x05b0_0000;
/// The first video chip's memory: its command tables, textures and colour tables.
pub const VDP1_VRAM: u32 = 0x05c0_0000;
/// The bytes of the first video chip's memory.
pub const VDP1_VRAM_SIZE: u32 = 0x0008_0000;
/// The first video chip's frame buffer: the one that is not on screen.
pub const VDP1_FRAME_BUFFER: u32 = 0x05c8_0000;
/// The bytes of one frame buffer of the first video chip.
pub const VDP1_FRAME_BUFFER_SIZE: u32 = 0x0004_0000;
/// The first video chip's registers.
pub const VDP1: u32 = 0x05d0_0000;
/// The second video chip's memory.
pub const VDP2_VRAM: u32 = 0x05e0_0000;
/// The bytes of the second video chip's memory.
pub const VDP2_VRAM_SIZE: u32 = 0x0008_0000;
/// The colour memory.
pub const COLOUR_RAM: u32 = 0x05f0_0000;
/// The bytes of the colour memory.
pub const COLOUR_RAM_SIZE: u32 = 0x0000_1000;
/// The second video chip's registers.
pub const VDP2: u32 = 0x05f8_0000;
/// The system control unit's registers.
pub const SCU: u32 = 0x05fe_0000;
/// The high work RAM, where programs run.
pub const HIGH_RAM: u32 = 0x0600_0000;
/// The bytes of the high work RAM.
pub const HIGH_RAM_SIZE: u32 = 0x0010_0000;

/// What is added to a physical address to reach it past the processor's cache.
pub const CACHE_THROUGH: u32 = 0x2000_0000;
/// The first of each SH-2's own registers.
pub const ON_CHIP: u32 = 0xffff_fe00;

/// The address that reaches `physical` past the processor's cache.
pub const fn cache_through(physical: u32) -> u32 {
    physical | CACHE_THROUGH
}

/// The system clock in hertz: an NTSC console showing 320 or 640 pixels across.
pub const CLOCK_NTSC_320: u32 = 26_874_100;
/// The system clock in hertz: an NTSC console showing 352 or 704 pixels across.
pub const CLOCK_NTSC_352: u32 = 28_636_400;
/// The system clock in hertz: a PAL console showing 320 or 640 pixels across.
pub const CLOCK_PAL_320: u32 = 26_687_500;
/// The system clock in hertz: a PAL console showing 352 or 704 pixels across.
pub const CLOCK_PAL_352: u32 = 28_437_500;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_devices_are_where_the_cache_through_addresses_put_them() {
        assert_eq!(cache_through(VDP2), 0x25f8_0000);
        assert_eq!(cache_through(SMPC), 0x2010_0000);
        assert_eq!(cache_through(SLAVE_CAPTURE), 0x2100_0000);
        assert_eq!(HIGH_RAM + HIGH_RAM_SIZE, 0x0610_0000);
        assert_eq!(VDP1_VRAM + VDP1_VRAM_SIZE, VDP1_FRAME_BUFFER);
    }
}
