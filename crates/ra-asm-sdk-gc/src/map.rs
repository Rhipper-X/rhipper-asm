//! The memory map, as physical addresses. As the boot ROM leaves the processor's address
//! translation, a physical address is seen twice: through the cache at [`CACHED`] and past it
//! at [`UNCACHED`]. A device is reached past the cache.

/// The main memory.
pub const MAIN_RAM: u32 = 0x0000_0000;
/// The bytes of the main memory.
pub const MAIN_RAM_SIZE: u32 = 0x0180_0000;
/// The embedded frame buffer: what the graphics processor draws into, a pixel at a time.
pub const EFB: u32 = 0x0800_0000;
/// The command processor's registers.
pub const CP: u32 = 0x0c00_0000;
/// The pixel engine's registers.
pub const PE: u32 = 0x0c00_1000;
/// The video interface's registers.
pub const VI: u32 = 0x0c00_2000;
/// The processor interface's registers.
pub const PI: u32 = 0x0c00_3000;
/// The memory interface's registers.
pub const MI: u32 = 0x0c00_4000;
/// The DSP interface's registers.
pub const DSP: u32 = 0x0c00_5000;
/// The disc interface's registers.
pub const DI: u32 = 0x0c00_6000;
/// The serial interface's registers.
pub const SI: u32 = 0x0c00_6400;
/// The external interface's registers.
pub const EXI: u32 = 0x0c00_6800;
/// The audio interface's registers.
pub const AI: u32 = 0x0c00_6c00;
/// The graphics FIFO's way in: what is written here, at any width, is a byte, two or four of
/// the command stream.
pub const FIFO: u32 = 0x0c00_8000;
/// The boot ROM.
pub const BOOT_ROM: u32 = 0xfff0_0000;

/// Where the processor sees physical memory through its cache.
pub const CACHED: u32 = 0x8000_0000;
/// Where the processor sees physical memory past its cache.
pub const UNCACHED: u32 = 0xc000_0000;

/// The address of `physical` through the cache.
pub const fn cached(physical: u32) -> u32 {
    physical | CACHED
}

/// The address of `physical` past the cache.
pub const fn uncached(physical: u32) -> u32 {
    physical | UNCACHED
}

/// The physical address of one of the two mirrors' addresses.
pub const fn physical(address: u32) -> u32 {
    address & 0x3fff_ffff
}

/// The bus clock in hertz.
pub const BUS_CLOCK: u32 = 162_000_000;
/// The processor's clock in hertz: three times the bus clock.
pub const CPU_CLOCK: u32 = 486_000_000;
/// The counts of the time base in a second: a quarter of the bus clock.
pub const TIME_BASE_HZ: u32 = BUS_CLOCK / 4;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_devices_are_where_the_uncached_mirror_puts_them() {
        assert_eq!(uncached(VI), 0xcc00_2000);
        assert_eq!(uncached(FIFO), 0xcc00_8000);
        assert_eq!(cached(0x3100), 0x8000_3100);
        assert_eq!(physical(0x8123_4560), 0x0123_4560);
        assert_eq!(physical(uncached(AI)), AI);
        assert_eq!(TIME_BASE_HZ, 40_500_000);
    }
}
