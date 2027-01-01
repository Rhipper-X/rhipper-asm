//! The image processing unit, which decodes MPEG-2 pictures and converts their colours.
//!
//! A program writes a command word, feeds coded data to the input FIFO (by hand or by the DMA
//! channel to the unit) and takes decoded data from the output FIFO (or by the channel from the
//! unit). The FIFOs are in [`crate::map`].

use crate::bus::Bus;

/// The command, written; the result of the last command, read.
pub const IPU_CMD: u32 = 0x1000_2000;
/// The control and status.
pub const IPU_CTRL: u32 = 0x1000_2010;
/// Where the unit is in its input: the bit in the current quadword, the quadwords in the FIFO
/// from bit 8 and those inside the unit from bit 16.
pub const IPU_BP: u32 = 0x1000_2020;
/// The next 32 bits of the input.
pub const IPU_TOP: u32 = 0x1000_2030;

/// The bits of the control register.
pub mod ctrl {
    /// An error in the coded data.
    pub const ERROR: u32 = 1 << 14;
    /// A start code was found.
    pub const START_CODE: u32 = 1 << 15;
    /// The bits a program sets: the picture's coding parameters.
    pub const SETTABLE: u32 = 0x47f3_0000;
    /// Written: resets the unit.
    pub const RESET: u32 = 1 << 30;
    /// A command is under way.
    pub const BUSY: u32 = 1 << 31;
}

/// The commands, the top four bits of the command word. That the number is there is the
/// repository's machine's; which number is which command is unchecked.
pub mod cmd {
    /// Clears the input FIFO; the option is the bit to start at.
    pub const BCLR: u32 = 0;
    /// Decodes a slice of an intra picture.
    pub const IDEC: u32 = 1;
    /// Decodes a macroblock.
    pub const BDEC: u32 = 2;
    /// Decodes a variable-length code.
    pub const VDEC: u32 = 3;
    /// Takes the option's bits off the input and gives the next 32.
    pub const FDEC: u32 = 4;
    /// Sets a quantizer matrix from the input.
    pub const SETIQ: u32 = 5;
    /// Sets the 16-bit colour table from the input.
    pub const SETVQ: u32 = 6;
    /// Converts decoded macroblocks to pixels.
    pub const CSC: u32 = 7;
    /// Packs pixels to fewer bits.
    pub const PACK: u32 = 8;
    /// Sets the thresholds of the alpha a conversion gives.
    pub const SETTH: u32 = 9;
}

/// A command word: a command of [`cmd`] and its 28 bits of option.
pub const fn command(command: u32, option: u32) -> u32 {
    command << 28 | (option & 0x0fff_ffff)
}

/// Resets the unit.
pub fn reset(bus: &mut impl Bus) {
    bus.write32(IPU_CTRL, ctrl::RESET);
}

/// Gives the unit a command.
pub fn start(bus: &mut impl Bus, word: u32) {
    bus.write32(IPU_CMD, word);
}

/// Whether a command is under way.
pub fn busy(bus: &mut impl Bus) -> bool {
    bus.read32(IPU_CTRL) & ctrl::BUSY != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_command_is_its_number_over_its_option() {
        assert_eq!(command(cmd::BCLR, 0), 0);
        assert_eq!(command(cmd::FDEC, 32), 0x4000_0020);
        assert_eq!(command(cmd::SETTH, 0xffff_ffff), 0x9fff_ffff);
    }

    #[test]
    fn the_unit_is_reset_started_and_asked() {
        let mut bus = Fake::new();
        reset(&mut bus);
        start(&mut bus, command(cmd::CSC, 1));
        assert!(bus.wrote(&[(IPU_CTRL, 32, 0x4000_0000), (IPU_CMD, 32, 0x7000_0001)]));
        bus.reply(IPU_CTRL, u128::from(ctrl::BUSY));
        assert!(busy(&mut bus));
    }
}
