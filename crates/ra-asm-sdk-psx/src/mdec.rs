//! The macroblock decoder: the pictures of a video go in as run-length coded coefficients of
//! 8 by 8 blocks and come out as pixels. A command word says what follows (macroblocks to
//! decode, the quantization tables, the table of the inverse transform); the words after it are
//! its data, and what it decodes is read back a word at a time or by DMA
//! ([`crate::dma::MDEC_IN`], [`crate::dma::MDEC_OUT`]).

use crate::bus::Bus;
use crate::map::MDEC;

/// A command or its data, when written; a word of what was decoded, when read.
pub const DATA: u32 = MDEC;
/// The control, when written; the status, when read.
pub const CONTROL: u32 = MDEC + 0x04;

flags! {
    /// The status register.
    Status: u32 {
        /// The words of the command's data still to come, less one.
        REMAINING = 0xffff;
        /// The block the decoder is at: 0 to 3 of brightness, 4 and 5 the colour differences.
        BLOCK = 7 << 16;
        /// Decoded pixels of fifteen bits get their mask bit set.
        SET_MASK = 1 << 23;
        /// Decoded values are signed.
        SIGNED = 1 << 24;
        /// The depth of what is decoded: two bits, as [`Depth`].
        DEPTH = 3 << 25;
        /// The decoder asks the DMA to take its pixels.
        OUT_REQUEST = 1 << 27;
        /// The decoder asks the DMA for its data.
        IN_REQUEST = 1 << 28;
        /// A command is at work.
        BUSY = 1 << 29;
        /// The decoder can take no more data.
        IN_FULL = 1 << 30;
        /// Nothing decoded waits to be read.
        OUT_EMPTY = 1 << 31;
    }
}

flags! {
    /// The control register.
    Control: u32 {
        /// The decoder asks the DMA to take its pixels as they come.
        ENABLE_OUT_REQUEST = 1 << 29;
        /// The decoder asks the DMA for its data.
        ENABLE_IN_REQUEST = 1 << 30;
        /// Ends the command at work and drops what was decoded.
        RESET = 1 << 31;
    }
}

/// The depth of what a decode command gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Depth {
    /// Four bits a pixel, of brightness alone.
    Mono4 = 0,
    /// Eight bits a pixel, of brightness alone.
    Mono8 = 1,
    /// Three bytes a pixel.
    Color24 = 2,
    /// Fifteen bits a pixel, as the video memory holds them.
    Color15 = 3,
}

/// The command that decodes macroblocks from the `words` words of data that follow.
pub const fn decode(depth: Depth, signed: bool, set_mask: bool, words: u16) -> u32 {
    1 << 29 | (depth as u32) << 27 | (signed as u32) << 26 | (set_mask as u32) << 25 | words as u32
}

/// The command that sets the quantization table of brightness from the sixteen words that
/// follow, and with `color` the table of colour from sixteen more.
pub const fn quantization(color: bool) -> u32 {
    2 << 29 | color as u32
}

/// The command that sets the inverse transform's table from the thirty-two words that follow.
pub const SCALE: u32 = 3 << 29;

/// The words of data [`quantization`] takes.
pub const fn quantization_words(color: bool) -> u32 {
    if color { 32 } else { 16 }
}

/// Resets the decoder and sets which requests it makes of the DMA.
pub fn reset(bus: &mut impl Bus, requests: Control) {
    bus.write32(CONTROL, Control::RESET.0);
    bus.write32(CONTROL, requests.without(Control::RESET).0);
}

/// The status now.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read32(CONTROL))
}

/// Writes a command and its data.
pub fn send(bus: &mut impl Bus, words: &[u32]) {
    for &word in words {
        bus.write32(DATA, word);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_command_holds_its_kind_in_the_top_three_bits() {
        assert_eq!(decode(Depth::Color24, false, false, 0x10), 0x3000_0010);
        assert_eq!(decode(Depth::Color15, true, true, 1), 0x3e00_0001);
        assert_eq!((quantization(true), SCALE), (0x4000_0001, 0x6000_0000));
        let mut bus = Fake::new();
        reset(&mut bus, Control::ENABLE_IN_REQUEST | Control::ENABLE_OUT_REQUEST);
        assert!(bus.wrote(&[(0x1f80_1824, 0x8000_0000), (0x1f80_1824, 0x6000_0000)]));
    }
}
