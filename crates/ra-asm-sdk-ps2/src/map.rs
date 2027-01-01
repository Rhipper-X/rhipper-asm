//! The Emotion Engine's memory map, as a program sees it. The kernel maps the registers, the
//! vector units' memory and the boot ROM at their physical addresses for a program, so an address
//! here is both. Main memory is also there twice more, past the processor's caches.

/// Main memory: 32 MiB from address zero.
pub const RAM: u32 = 0;
/// The bytes of main memory.
pub const RAM_SIZE: u32 = 32 << 20;
/// Main memory again, read and written past the caches.
pub const RAM_UNCACHED: u32 = 0x2000_0000;
/// The second uncached copy of main memory.
pub const RAM_UNCACHED_2: u32 = 0x3000_0000;
/// The Emotion Engine's registers: 64 KiB of them.
pub const REGISTERS: u32 = 0x1000_0000;
/// The bytes the registers take.
pub const REGISTERS_SIZE: u32 = 0x1_0000;
/// The first vector unit's program memory, 4 KiB.
pub const VU0_CODE: u32 = 0x1100_0000;
/// The first vector unit's data memory, 4 KiB.
pub const VU0_DATA: u32 = 0x1100_4000;
/// The second vector unit's program memory, 16 KiB.
pub const VU1_CODE: u32 = 0x1100_8000;
/// The second vector unit's data memory, 16 KiB.
pub const VU1_DATA: u32 = 0x1100_c000;
/// The bytes of a memory of the first vector unit.
pub const VU0_SIZE: u32 = 0x1000;
/// The bytes of a memory of the second vector unit.
pub const VU1_SIZE: u32 = 0x4000;
/// The Graphics Synthesizer's privileged registers.
pub const GS: u32 = 0x1200_0000;
/// The bytes the privileged registers take.
pub const GS_SIZE: u32 = 0x2000;
/// The I/O processor's 2 MiB of memory, as the Emotion Engine reaches it.
pub const IOP_RAM: u32 = 0x1c00_0000;
/// The boot ROM, 4 MiB, at the same address on both processors.
pub const ROM: u32 = 0x1fc0_0000;
/// The bytes of the boot ROM.
pub const ROM_SIZE: u32 = 4 << 20;
/// The scratchpad: 16 KiB of memory inside the processor.
pub const SCRATCHPAD: u32 = 0x7000_0000;
/// The bytes of the scratchpad.
pub const SCRATCHPAD_SIZE: u32 = 0x4000;
/// The kernel's cached segment.
pub const KSEG0: u32 = 0x8000_0000;
/// The kernel's uncached segment.
pub const KSEG1: u32 = 0xa000_0000;

/// The first vector unit's interface's FIFO: a quadword wide, as all four are.
pub const VIF0_FIFO: u32 = 0x1000_4000;
/// The second vector unit's interface's FIFO.
pub const VIF1_FIFO: u32 = 0x1000_5000;
/// The GIF's FIFO, the third path to the Graphics Synthesizer.
pub const GIF_FIFO: u32 = 0x1000_6000;
/// The image unit's FIFO of decoded data, read.
pub const IPU_OUT_FIFO: u32 = 0x1000_7000;
/// The image unit's FIFO of coded data, written.
pub const IPU_IN_FIFO: u32 = 0x1000_7010;
/// The serial port's transmit FIFO: a byte written is a character sent.
pub const SIO_TXFIFO: u32 = 0x1000_f180;
/// The serial port's status. Unchecked: the repository's machine keeps what is written there
/// and reads zero, which is a port that can always send.
pub const SIO_ISR: u32 = 0x1000_f130;
/// The bit of [`SIO_ISR`] that says the transmit FIFO is full. Unchecked, as the register is.
pub const SIO_ISR_TX_FULL: u32 = 0x8000;

/// The processor's cycles in a second.
pub const CPU_CLOCK: u32 = 294_912_000;
/// The bus clock, which the timers count: half the processor's.
pub const BUS_CLOCK: u32 = CPU_CLOCK / 2;

/// The address that reaches a physical address past the processor's caches: main memory through
/// its uncached copy, everything else where it is.
pub const fn uncached(physical: u32) -> u32 {
    if physical < RAM_SIZE { physical | RAM_UNCACHED } else { physical }
}

/// The physical address of a program's address: the kernel's segments and the copies of main
/// memory folded away. The scratchpad has none and stays as it is.
pub const fn physical(address: u32) -> u32 {
    if address >= KSEG0 {
        address & 0x1fff_ffff
    } else if address >= RAM_UNCACHED && address < RAM_UNCACHED_2 + RAM_SIZE {
        address & (RAM_SIZE - 1)
    } else {
        address
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_reached_past_the_caches_and_a_register_where_it_is() {
        assert_eq!(uncached(0x0010_0000), 0x2010_0000);
        assert_eq!(uncached(GS + 0x1000), 0x1200_1000);
        assert_eq!(uncached(SCRATCHPAD), SCRATCHPAD);
    }

    #[test]
    fn the_segments_and_the_copies_fold_to_one_address() {
        assert_eq!(physical(0xb000_f000), 0x1000_f000);
        assert_eq!(physical(0x8010_0000), 0x0010_0000);
        assert_eq!(physical(0x2010_0000), 0x0010_0000);
        assert_eq!(physical(0x3010_0000), 0x0010_0000);
        assert_eq!(physical(0x1000_f000), 0x1000_f000);
        assert_eq!(physical(SCRATCHPAD + 16), SCRATCHPAD + 16);
    }
}
