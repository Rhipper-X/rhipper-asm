//! The memory map: the RAM, the scratchpad, the ROM, the I/O ports and the three expansion
//! regions at their physical addresses, the processor's segments they are seen through, and the
//! clocks the machine's time is counted in.

/// The main RAM.
pub const RAM: u32 = 0x0000_0000;
/// The bytes of the main RAM.
pub const RAM_SIZE: u32 = 0x20_0000;
/// The bytes the RAM answers over: its two megabytes four times.
pub const RAM_WINDOW: u32 = 0x80_0000;
/// The first expansion region: the parallel port.
pub const EXPANSION1: u32 = 0x1f00_0000;
/// The scratchpad: a kilobyte of fast memory, which is the processor's data cache put to use.
pub const SCRATCHPAD: u32 = 0x1f80_0000;
/// The bytes of the scratchpad.
pub const SCRATCHPAD_SIZE: u32 = 0x400;
/// The I/O ports.
pub const PORTS: u32 = 0x1f80_1000;
/// The bytes the I/O ports span, the second expansion region with them.
pub const PORTS_SIZE: u32 = 0x2000;
/// The memory control registers: where the expansions are and how slow each bus is.
pub const MEMORY_CONTROL: u32 = PORTS;
/// The controller and memory card port.
pub const JOY: u32 = PORTS + 0x040;
/// The serial port.
pub const SIO: u32 = PORTS + 0x050;
/// The RAM's size register.
pub const RAM_CONTROL: u32 = PORTS + 0x060;
/// The interrupt controller.
pub const IRQ: u32 = PORTS + 0x070;
/// The DMA channels.
pub const DMA: u32 = PORTS + 0x080;
/// The three root counters.
pub const TIMERS: u32 = PORTS + 0x100;
/// The CD-ROM controller.
pub const CDROM: u32 = PORTS + 0x800;
/// The GPU.
pub const GPU: u32 = PORTS + 0x810;
/// The macroblock decoder.
pub const MDEC: u32 = PORTS + 0x820;
/// The sound unit.
pub const SPU: u32 = PORTS + 0xc00;
/// The second expansion region: a development board's ports.
pub const EXPANSION2: u32 = 0x1f80_2000;
/// The third expansion region, with nothing on it in a retail console.
pub const EXPANSION3: u32 = 0x1fa0_0000;
/// The BIOS ROM.
pub const ROM: u32 = 0x1fc0_0000;
/// The bytes of the BIOS ROM.
pub const ROM_SIZE: u32 = 0x8_0000;
/// The cache control register, which is in no segment: this is its whole address.
pub const CACHE_CONTROL: u32 = 0xfffe_0130;

/// The memory control registers, and what the BIOS leaves in each.
pub mod control {
    use super::MEMORY_CONTROL;

    /// Where the first expansion region is.
    pub const EXPANSION1_BASE: u32 = MEMORY_CONTROL;
    /// Where the second expansion region is.
    pub const EXPANSION2_BASE: u32 = MEMORY_CONTROL + 0x04;
    /// The first expansion region's delay and bus width.
    pub const EXPANSION1_DELAY: u32 = MEMORY_CONTROL + 0x08;
    /// The third expansion region's.
    pub const EXPANSION3_DELAY: u32 = MEMORY_CONTROL + 0x0c;
    /// The ROM's.
    pub const ROM_DELAY: u32 = MEMORY_CONTROL + 0x10;
    /// The sound unit's.
    pub const SPU_DELAY: u32 = MEMORY_CONTROL + 0x14;
    /// The CD-ROM controller's.
    pub const CDROM_DELAY: u32 = MEMORY_CONTROL + 0x18;
    /// The second expansion region's.
    pub const EXPANSION2_DELAY: u32 = MEMORY_CONTROL + 0x1c;
    /// The periods every delay register's bits add.
    pub const COMMON_DELAY: u32 = MEMORY_CONTROL + 0x20;

    /// What the BIOS leaves in [`EXPANSION1_DELAY`].
    pub const EXPANSION1_DELAY_BIOS: u32 = 0x0013_243f;
    /// What the BIOS leaves in [`EXPANSION3_DELAY`].
    pub const EXPANSION3_DELAY_BIOS: u32 = 0x0000_3022;
    /// What the BIOS leaves in [`ROM_DELAY`].
    pub const ROM_DELAY_BIOS: u32 = 0x0013_243f;
    /// What the BIOS leaves in [`SPU_DELAY`].
    pub const SPU_DELAY_BIOS: u32 = 0x2009_31e1;
    /// What the BIOS leaves in [`CDROM_DELAY`].
    pub const CDROM_DELAY_BIOS: u32 = 0x0002_0843;
    /// What the BIOS leaves in [`EXPANSION2_DELAY`].
    pub const EXPANSION2_DELAY_BIOS: u32 = 0x0007_0777;
    /// What the BIOS leaves in [`COMMON_DELAY`].
    pub const COMMON_DELAY_BIOS: u32 = 0x0003_1125;
    /// What the BIOS leaves in the RAM's size register.
    pub const RAM_CONTROL_BIOS: u32 = 0x0000_0b88;

    /// A delay register's read delay, less one: four bits.
    pub const READ_DELAY_SHIFT: u32 = 4;
    /// A delay register adds the common register's recovery period.
    pub const RECOVERY: u32 = 1 << 8;
    /// A delay register adds the common register's floating period.
    pub const FLOAT: u32 = 1 << 10;
    /// A delay register adds the common register's strobe period.
    pub const STROBE: u32 = 1 << 11;
    /// The region's bus is sixteen bits wide; clear, eight.
    pub const WIDE: u32 = 1 << 12;
}

/// A development board's ports in the second expansion region. A retail console has nothing
/// there: its reads are ones and its writes go nowhere.
pub mod debug {
    use super::EXPANSION2;

    /// The POST display: a byte that shows how far the kernel's start is.
    pub const POST: u32 = EXPANSION2 + 0x41;
    /// A byte written here is a character of the board's terminal. Read as a word, the four
    /// bytes from here are [`IDENTIFIER`] where the ports exist.
    pub const TTY: u32 = EXPANSION2 + 0x80;
    /// A halfword written here ends the program with that code.
    pub const EXIT: u32 = EXPANSION2 + 0x82;
    /// What a word read at [`TTY`] gives where the debug ports exist.
    pub const IDENTIFIER: u32 = 0x5853_4350;
}

/// The user segment: the RAM at its physical addresses.
pub const KUSEG: u32 = 0x0000_0000;
/// The cached kernel segment.
pub const KSEG0: u32 = 0x8000_0000;
/// The uncached kernel segment.
pub const KSEG1: u32 = 0xa000_0000;

/// The address of `physical` in the cached kernel segment.
pub const fn kseg0(physical: u32) -> u32 {
    KSEG0 | (physical & 0x1fff_ffff)
}

/// The address of `physical` in the uncached kernel segment.
pub const fn kseg1(physical: u32) -> u32 {
    KSEG1 | (physical & 0x1fff_ffff)
}

/// The physical address a program's address reaches through the segments.
pub const fn physical(address: u32) -> u32 {
    if address == CACHE_CONTROL { address } else { address & 0x1fff_ffff }
}

/// Where the kernel puts a program's stack when its header names none.
pub const PROGRAM_STACK: u32 = 0x801f_fff0;

/// The processor's cycles in a second.
pub const CLOCK: u32 = 33_868_800;
/// The cycles of the video clock to seven of the processor's: eleven.
pub const VIDEO_CLOCK: (u32, u32) = (11, 7);

/// A television system's timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Video {
    /// The scanlines of a frame, the vertical blank's with them.
    pub lines: u32,
    /// The cycles of the video clock in ten scanlines.
    pub line_clocks_x10: u32,
}

impl Video {
    /// The American system: 263 lines of 3413.6 video clocks.
    pub const NTSC: Self = Self { lines: 263, line_clocks_x10: 34_136 };
    /// The European system: 314 lines of 3406 video clocks.
    pub const PAL: Self = Self { lines: 314, line_clocks_x10: 34_060 };

    /// The processor's cycles in a frame.
    pub const fn frame_cycles(self) -> u64 {
        self.lines as u64 * self.line_clocks_x10 as u64 * 7 / 110
    }

    /// Frames a second, in thousandths.
    pub const fn refresh_mhz(self) -> u32 {
        (CLOCK as u64 * 1000 / self.frame_cycles()) as u32
    }

    /// The microseconds `lines` scanlines take.
    pub const fn lines_to_us(self, lines: u64) -> u64 {
        // A line is `line_clocks_x10 * 7 / 110` cycles of `CLOCK` a second.
        scale(lines, self.line_clocks_x10 as u64 * 7 * 1_000_000, 110 * CLOCK as u64)
    }

    /// The scanlines that pass in `us` microseconds, rounded up.
    pub const fn us_to_lines(self, us: u64) -> u64 {
        let (numerator, denominator) = (110 * CLOCK as u64, self.line_clocks_x10 as u64 * 7 * 1_000_000);
        scale(us, numerator, denominator) + 1
    }

    /// The sound unit's samples, at 44100 a second, that `lines` scanlines take.
    pub const fn lines_to_samples(self, lines: u64) -> u64 {
        // The sound unit steps once in 768 cycles.
        scale(lines, self.line_clocks_x10 as u64 * 7, 110 * 768)
    }
}

/// `value * numerator / denominator` without the product overflowing for any value a console
/// counts in its life.
const fn scale(value: u64, numerator: u64, denominator: u64) -> u64 {
    (value / denominator) * numerator + (value % denominator) * numerator / denominator
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_folds_through_the_segments() {
        assert_eq!(kseg1(GPU), 0xbf80_1810);
        assert_eq!(kseg0(RAM + 0x1_0000), 0x8001_0000);
        assert_eq!(physical(0xbfc0_0000), ROM);
        assert_eq!(physical(0x8001_0000), 0x1_0000);
        assert_eq!(physical(CACHE_CONTROL), CACHE_CONTROL);
    }

    #[test]
    fn a_frame_is_the_cycles_a_console_counts() {
        assert_eq!(Video::NTSC.frame_cycles(), 571_312);
        assert_eq!(Video::PAL.frame_cycles(), 314 * 3406 * 7 / 11);
        // A frame's lines take a frame's time, to the microsecond.
        assert_eq!(Video::NTSC.lines_to_us(263), 571_312 * 1_000_000 / u64::from(CLOCK));
        assert_eq!(Video::NTSC.lines_to_samples(263), 571_312 / 768);
        assert!(Video::NTSC.us_to_lines(16_000) >= 249);
    }
}
