//! The memory map, and the device registers, for code that runs in kernel mode. A user program
//! sees only the memories; everything else it does is a call.
//!
//! The addresses are physical. The processor reaches them through its segments: cached at
//! [`KSEG0`], uncached at [`KSEG1`], and a user program at the physical address itself or at
//! its uncached mirror, [`USER_UNCACHED`] above it.
//!
//! Only what this repository's machine answers is here: every device's place, and the registers
//! of the interrupt controller, the system timer, the graphics engine, the display's line
//! counter and the serial port. The other devices have their places and no registers yet.

/// The cached segment of kernel mode.
pub const KSEG0: u32 = 0x8000_0000;
/// The uncached segment of kernel mode.
pub const KSEG1: u32 = 0xa000_0000;
/// The bit that makes a user-mode address its uncached mirror.
pub const USER_UNCACHED: u32 = 0x4000_0000;
/// The bits of an address below those that pick the segment.
pub const PHYSICAL: u32 = 0x1fff_ffff;

/// The physical address a virtual one is at.
pub const fn physical(address: u32) -> u32 {
    address & PHYSICAL
}

/// A physical address through the cached kernel segment.
pub const fn kseg0(physical: u32) -> u32 {
    KSEG0 | physical & PHYSICAL
}

/// A physical address through the uncached kernel segment.
pub const fn kseg1(physical: u32) -> u32 {
    KSEG1 | physical & PHYSICAL
}

/// The scratchpad: 16 KiB of fast memory.
pub const SCRATCHPAD: u32 = 0x0001_0000;
pub const SCRATCHPAD_SIZE: u32 = 0x4000;
/// The video memory, 2 MiB, which repeats through 8 MiB.
pub const VRAM: u32 = 0x0400_0000;
pub const VRAM_SIZE: u32 = 0x0020_0000;
/// The main memory, 32 MiB.
pub const RAM: u32 = 0x0800_0000;
pub const RAM_SIZE: u32 = 0x0200_0000;
/// The part of the main memory the kernel keeps: its first 8 MiB.
pub const KERNEL_RAM_SIZE: u32 = 0x0080_0000;
/// The part of the main memory user programs have: the rest.
pub const USER_RAM: u32 = RAM + KERNEL_RAM_SIZE;
pub const USER_RAM_SIZE: u32 = RAM_SIZE - KERNEL_RAM_SIZE;
/// Where the loader puts a user program: past the 16 KiB the kernel keeps at the start of the
/// user memory.
pub const USER_LOAD: u32 = USER_RAM + 0x4000;
/// The memory at the reset vector, 64 KiB, once the boot ROM is out of the way.
pub const VECTORS: u32 = 0x1fc0_0000;
pub const VECTORS_SIZE: u32 = 0x0001_0000;

/// The system control: clocks, resets and the memory stick slot's switch.
pub const SYSTEM: u32 = 0x1c10_0000;
/// Its register that asks the media processor for something.
pub const SYSTEM_MEDIA_ASK: u32 = SYSTEM + 0x44;
/// Its register of the devices held in reset, a bit each.
pub const SYSTEM_RESETS: u32 = SYSTEM + 0x4c;
/// The bits of [`SYSTEM_RESETS`] for the media processor and the graphics engine.
pub const RESET_MEDIA: u32 = 1 << 2;
pub const RESET_GRAPHICS: u32 = 1 << 3;
/// Its register of the memory stick slot's switch and what the switch saw.
pub const SYSTEM_SLOT: u32 = SYSTEM + 0x80;

/// The interrupt controller: three sets of lines, 32 a set, 16 bytes of registers a set.
pub const INTERRUPTS: u32 = 0x1c30_0000;
/// In a set: the lines that are raised and let through; a write clears latched lines of the
/// first set.
pub const INTERRUPTS_PENDING: u32 = 0x0;
/// In a set: the lines that are raised.
pub const INTERRUPTS_RAISED: u32 = 0x4;
/// In a set: the lines that are let through.
pub const INTERRUPTS_MASK: u32 = 0x8;

/// A register of set `set` of the interrupt controller.
pub const fn interrupts(set: u32, register: u32) -> u32 {
    INTERRUPTS + 0x10 * set + register
}

/// The interrupt controller's lines, of its first set.
pub mod line {
    pub const PINS: u32 = 4;
    pub const DISC: u32 = 5;
    pub const DRIVE: u32 = 6;
    pub const STICK: u32 = 7;
    pub const SOUND: u32 = 10;
    pub const I2C: u32 = 12;
    pub const TIMER: u32 = 15;
    /// The system timer's compare, which the kernel switches threads by.
    pub const THREAD: u32 = 19;
    pub const NAND: u32 = 20;
    pub const COPIER: u32 = 21;
    pub const DMA: u32 = 22;
    pub const KIRK: u32 = 24;
    pub const GE: u32 = 25;
    /// The vertical blank.
    pub const BLANK: u32 = 30;
    /// The media processor.
    pub const MEDIA: u32 = 31;
}

/// The four hardware timers.
pub const TIMERS: u32 = 0x1c50_0000;
/// The system timer: a count of microseconds, and the count it interrupts at.
pub const SYSTEM_TIME: u32 = 0x1c60_0000;
pub const SYSTEM_TIME_COMPARE: u32 = 0x1c60_0004;
/// The memory controller that copies blocks on its own.
pub const COPIER: u32 = 0x1c80_0000;
/// The two memory controllers of eight channels each.
pub const DMA: [u32; 2] = [0x1c90_0000, 0x1ca0_0000];
/// The flash's controller, and the page and the spare bytes it has read.
pub const NAND: u32 = 0x1d10_1000;
pub const NAND_PAGE: u32 = 0x1ff0_0000;
pub const NAND_SPARE: u32 = 0x1ff0_0800;
/// The memory stick slot's controller.
pub const STICK: u32 = 0x1d20_0000;
/// The cipher unit.
pub const KIRK: u32 = 0x1de0_0000;
/// The disc drive's bus.
pub const DRIVE: u32 = 0x1df0_0000;
/// The sound device.
pub const SOUND: u32 = 0x1e00_0000;
/// The slow two-wire bus.
pub const I2C: u32 = 0x1e20_0000;
/// The pins.
pub const PINS: u32 = 0x1e24_0000;
/// The serial port to the system controller.
pub const SYSCON: u32 = 0x1e58_0000;

/// The serial port a kernel writes its text to: the byte to send, and its status.
pub const SERIAL: u32 = 0x1e4c_0000;
pub const SERIAL_STATUS: u32 = 0x1e4c_0018;

/// The display: the count of lines since the start, and that count as it was at the last sync.
pub const DISPLAY: u32 = 0x1e74_0000;
pub const DISPLAY_LINES: u32 = 0x1e74_0004;
pub const DISPLAY_LINES_AT_SYNC: u32 = 0x1e74_0008;
/// The display's lines in a frame, of which the picture is 272.
pub const LINES: u32 = 286;

/// The graphics engine.
pub const GE: u32 = 0x1d40_0000;

/// The graphics engine's registers, from [`GE`].
pub mod ge {
    /// The size of the video memory, in kilobytes.
    pub const VRAM_SIZE: u32 = 0x008;
    /// Bit zero runs the list; bits eight and nine are how deep its calls are.
    pub const CONTROL: u32 = 0x100;
    /// The address of the list's next word.
    pub const LIST: u32 = 0x108;
    /// The address the list stops at; a write lets it run that far.
    pub const STALL: u32 = 0x10c;
    /// The two addresses its calls return to.
    pub const RETURNS: u32 = 0x110;
    /// Where the next drawing's vertices and indices are.
    pub const VERTICES: u32 = 0x118;
    pub const INDICES: u32 = 0x11c;
    /// The offset added to the list's addresses, and the two kept over its calls.
    pub const OFFSET: u32 = 0x120;
    pub const OFFSETS: u32 = 0x124;
    /// The interrupts that are raised: the `INTERRUPT_*` bits.
    pub const STATUS: u32 = 0x304;
    /// The interrupts that are let through; a write adds to them.
    pub const MASK: u32 = 0x308;
    /// A write takes interrupts out of the mask.
    pub const MASK_CLEAR: u32 = 0x30c;
    /// A write takes raised interrupts down.
    pub const STATUS_CLEAR: u32 = 0x310;
    /// The last word of each command, 256 of them.
    pub const STATE: u32 = 0x800;
    /// The matrices, a word a number: eight bones of twelve, the world, the view, the
    /// projection of sixteen, the texture.
    pub const BONES: u32 = 0xc00;
    pub const WORLD: u32 = 0xd80;
    pub const VIEW: u32 = 0xdb0;
    pub const PROJECTION: u32 = 0xde0;
    pub const TEXTURE: u32 = 0xe20;

    /// A list raised its signal.
    pub const INTERRUPT_SIGNAL: u32 = 1;
    /// A list ended.
    pub const INTERRUPT_END: u32 = 2;
    /// A list raised its finish.
    pub const INTERRUPT_FINISH: u32 = 4;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_folds_through_the_segments() {
        assert_eq!(kseg0(RAM), 0x8800_0000);
        assert_eq!(kseg1(GE + ge::CONTROL), 0xbd40_0100);
        assert_eq!(physical(0x8840_0040), 0x0840_0040);
        assert_eq!(physical(USER_UNCACHED | VRAM), VRAM);
        assert_eq!((USER_RAM, USER_RAM_SIZE, USER_LOAD), (0x0880_0000, 0x0180_0000, 0x0880_4000));
        assert_eq!(interrupts(2, INTERRUPTS_MASK), 0x1c30_0028);
    }
}
