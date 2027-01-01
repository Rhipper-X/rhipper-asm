//! The two vector units' interfaces: their registers, and the codes of the stream they take.
//!
//! A VIF takes 32-bit words, by its FIFO or its DMA channel. Each code is one word: the command
//! in bits 24 to 30, a count in bits 16 to 23 and an immediate in the low sixteen, with data
//! words behind it for some. The codes load a unit's program and data memory, start its
//! program, and on the second interface pass GIF packets on to the Graphics Synthesizer.
//!
//! The units' memories are in [`crate::map`]: 4 KiB of program and of data for the first, 16 KiB
//! of each for the second.

use crate::bus::Bus;

/// The first interface's registers.
pub const VIF0: u32 = 0x1000_3800;
/// The second interface's registers.
pub const VIF1: u32 = 0x1000_3c00;

/// The status, from an interface's base.
pub const STAT: u32 = 0x00;
/// The reset and stop switches, from an interface's base; written only.
pub const FBRST: u32 = 0x10;
/// The error mask, from an interface's base. Unchecked.
pub const ERR: u32 = 0x20;
/// The last `MARK` code's value.
pub const MARK: u32 = 0x30;
/// The write cycle of an unpack: `CL` in the low byte, `WL` above it.
pub const CYCLE: u32 = 0x40;
/// How an unpack adds the row registers.
pub const MODE: u32 = 0x50;
/// The count left of the code under way. Unchecked.
pub const NUM: u32 = 0x60;
/// The write mask of an unpack.
pub const MASK: u32 = 0x70;
/// The last code read.
pub const CODE: u32 = 0x80;
/// The next `ITOP`.
pub const ITOPS: u32 = 0x90;
/// The base of the double buffer; second interface only.
pub const BASE: u32 = 0xa0;
/// The offset of the double buffer's other half; second interface only.
pub const OFST: u32 = 0xb0;
/// The next `TOP`; second interface only.
pub const TOPS: u32 = 0xc0;
/// What the unit's program reads as `ITOP`. Unchecked.
pub const ITOP: u32 = 0xd0;
/// What the unit's program reads as `TOP`; second interface only. Unchecked.
pub const TOP: u32 = 0xe0;

/// The bits of the status register that the repository's machine sets.
pub mod stat {
    /// A `MARK` code came.
    pub const MARK: u32 = 1 << 6;
    /// The stream was stopped by the stop switch.
    pub const STOPPED: u32 = 1 << 8;
    /// The stream was broken off by the force-break switch.
    pub const BROKEN: u32 = 1 << 9;
    /// The stream stands behind a code that interrupted.
    pub const STALLED: u32 = 1 << 10;
    /// A code interrupted.
    pub const INTERRUPTED: u32 = 1 << 11;
}

/// The bits of the reset register. Unchecked but for what they are called in the machine: it
/// acts on the register as a whole.
pub mod fbrst {
    /// Resets the interface.
    pub const RESET: u32 = 1 << 0;
    /// Breaks off the stream at once.
    pub const FORCE_BREAK: u32 = 1 << 1;
    /// Stops the stream after the code under way.
    pub const STOP: u32 = 1 << 2;
    /// Lets a stopped or stalled stream go on.
    pub const CANCEL: u32 = 1 << 3;
}

/// The commands, bits 24 to 30 of a code. The machine of this repository acts on every one
/// here but `NOP`, `FLUSHE` and `FLUSH`, which are unchecked.
pub mod cmd {
    /// Nothing.
    pub const NOP: u32 = 0x00;
    /// Sets the write cycle from the immediate.
    pub const STCYCL: u32 = 0x01;
    /// Sets the double buffer's offset; second interface.
    pub const OFFSET: u32 = 0x02;
    /// Sets the double buffer's base; second interface.
    pub const BASE: u32 = 0x03;
    /// Sets the next `ITOP`.
    pub const ITOP: u32 = 0x04;
    /// Sets the unpack mode.
    pub const STMOD: u32 = 0x05;
    /// Masks the GIF's third path when bit 15 of the immediate is set; second interface.
    pub const MSKPATH3: u32 = 0x06;
    /// Sets the mark register.
    pub const MARK: u32 = 0x07;
    /// Waits for the unit's program to end.
    pub const FLUSHE: u32 = 0x10;
    /// Waits for the program and for the unit's packets to the synthesizer; second interface.
    pub const FLUSH: u32 = 0x11;
    /// As `FLUSH`, and for the third path too; second interface.
    pub const FLUSHA: u32 = 0x13;
    /// Starts the unit's program at the immediate, counted in instructions.
    pub const MSCAL: u32 = 0x14;
    /// As `MSCAL` after a `FLUSH`; second interface.
    pub const MSCALF: u32 = 0x15;
    /// Goes on with the unit's program where it ended.
    pub const MSCNT: u32 = 0x17;
    /// Sets the unpack mask from the word that follows.
    pub const STMASK: u32 = 0x20;
    /// Sets the four row registers from the four words that follow.
    pub const STROW: u32 = 0x30;
    /// Sets the four column registers from the four words that follow.
    pub const STCOL: u32 = 0x31;
    /// Loads the count's instructions, two words each, into program memory at the immediate.
    pub const MPG: u32 = 0x4a;
    /// Passes the immediate's quadwords on to the synthesizer as GIF packets; second interface.
    pub const DIRECT: u32 = 0x50;
    /// As `DIRECT`, without coming between an image transfer's data; second interface.
    pub const DIRECTHL: u32 = 0x51;
    /// The first of the unpack commands: the format is in its low four bits, and bit 4 turns
    /// the mask on.
    pub const UNPACK: u32 = 0x60;
}

/// The bit of a code that asks for an interrupt.
pub const INTERRUPT: u32 = 1 << 31;

/// A code: a command of [`cmd`], its count and its immediate.
pub const fn code(command: u32, count: u8, immediate: u16) -> u32 {
    (command & 0x7f) << 24 | (count as u32) << 16 | immediate as u32
}

/// The unpack command for vectors of `components` parts (1 to 4) of `bits` each (32, 16, 8, or
/// 5 for the 16-bit colour, which has four parts), with the mask on or off. The layout of the
/// format is unchecked: the repository's machine decodes it in code this crate has no test
/// against.
pub const fn unpack(components: u32, bits: u32, masked: bool) -> u32 {
    let width = match bits {
        32 => 0,
        16 => 1,
        8 => 2,
        _ => 3,
    };
    cmd::UNPACK | (masked as u32) << 4 | ((components - 1) & 3) << 2 | width
}

/// Resets interface `base`.
pub fn reset(bus: &mut impl Bus, base: u32) {
    bus.write32(base + FBRST, fbrst::RESET);
}

/// The status of interface `base`.
pub fn status(bus: &mut impl Bus, base: u32) -> u32 {
    bus.read32(base + STAT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_code_has_its_command_its_count_and_its_immediate() {
        assert_eq!(code(cmd::STCYCL, 0, 0x0404), 0x0100_0404);
        assert_eq!(code(cmd::MPG, 16, 0x10), 0x4a10_0010);
        assert_eq!(code(cmd::DIRECT, 0, 6), 0x5000_0006);
        assert_eq!(code(cmd::MSCAL, 0, 0) | INTERRUPT, 0x9400_0000);
        assert_eq!(code(unpack(4, 32, false), 8, 0x8000), 0x6c08_8000);
        assert_eq!(unpack(4, 5, true), 0x7f);
    }

    #[test]
    fn an_interface_is_reset_through_its_own_register() {
        let mut bus = Fake::new();
        reset(&mut bus, VIF1);
        assert!(bus.wrote(&[(0x1000_3c10, 32, 1)]));
        bus.set(VIF0, 32, u128::from(stat::STALLED));
        assert_eq!(status(&mut bus, VIF0), 0x400);
    }
}
