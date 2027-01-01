//! The DSP interface: the mailboxes to the sound DSP, its control, the auxiliary memory's DMA,
//! and the DMA that plays samples out of main memory. Every register is 16 bits.
//!
//! The samples the audio DMA plays are 16 bits, big-endian, two to a moment: the right one
//! first, then the left. It plays a buffer of whole blocks of 32 bytes, eight moments each, and
//! when it reaches the end it starts again with whatever address and length the registers hold
//! then, and raises its interrupt. The audio interface's control register picks the rate.

use crate::bus::Bus;
use crate::map::DSP;

/// The mailbox to the DSP, high half; the low half follows.
pub const MAIL_OUT: u32 = DSP;
/// The mailbox from the DSP, high half; the low half follows.
pub const MAIL_IN: u32 = DSP + 0x04;
/// The control and status register.
pub const CSR: u32 = DSP + 0x0a;
/// The auxiliary memory's size.
pub const ARAM_SIZE: u32 = DSP + 0x12;
/// The auxiliary memory's mode.
pub const ARAM_MODE: u32 = DSP + 0x16;
/// The auxiliary memory's refresh.
pub const ARAM_REFRESH: u32 = DSP + 0x1a;
/// The main memory address of the auxiliary memory's DMA, high half; the low half follows.
pub const ARAM_DMA_MAIN: u32 = DSP + 0x20;
/// The auxiliary memory address of its DMA, high half; the low half follows.
pub const ARAM_DMA_AUX: u32 = DSP + 0x24;
/// The direction and length of the auxiliary memory's DMA, high half; the low half follows.
pub const ARAM_DMA_COUNT: u32 = DSP + 0x28;
/// The audio DMA's address, high half.
pub const AUDIO_ADDRESS_HIGH: u32 = DSP + 0x30;
/// The audio DMA's address, low half.
pub const AUDIO_ADDRESS_LOW: u32 = DSP + 0x32;
/// The audio DMA's control: the play bit and the length in blocks.
pub const AUDIO_CONTROL: u32 = DSP + 0x36;
/// The blocks the audio DMA has left of its buffer, read only.
pub const AUDIO_LEFT: u32 = DSP + 0x3a;

/// The control: the DSP is reset.
pub const CSR_RESET: u16 = 1 << 0;
/// The control: the DSP is sent an interrupt.
pub const CSR_INTERRUPT_DSP: u16 = 1 << 1;
/// The control: the DSP is halted.
pub const CSR_HALT: u16 = 1 << 2;
/// The status: the audio DMA reached the end of its buffer. A write of one acknowledges it.
pub const CSR_AUDIO_INTERRUPT: u16 = 1 << 3;
/// The control: the audio DMA's interrupt may reach the processor.
pub const CSR_AUDIO_ENABLE: u16 = 1 << 4;
/// The status: the auxiliary memory's DMA ended. A write of one acknowledges it.
pub const CSR_ARAM_INTERRUPT: u16 = 1 << 5;
/// The control: the auxiliary memory's interrupt may reach the processor.
pub const CSR_ARAM_ENABLE: u16 = 1 << 6;
/// The status: the DSP interrupts. A write of one acknowledges it.
pub const CSR_DSP_INTERRUPT: u16 = 1 << 7;
/// The control: the DSP's interrupt may reach the processor.
pub const CSR_DSP_ENABLE: u16 = 1 << 8;
/// The status: the auxiliary memory's DMA runs.
pub const CSR_ARAM_BUSY: u16 = 1 << 9;
/// The three interrupt flags, which a write of the register must leave clear unless it means to
/// acknowledge them.
pub const CSR_FLAGS: u16 = CSR_AUDIO_INTERRUPT | CSR_ARAM_INTERRUPT | CSR_DSP_INTERRUPT;

/// The audio DMA's control: it plays.
pub const AUDIO_PLAY: u16 = 1 << 15;
/// The bytes of one block of the audio DMA.
pub const BLOCK: u32 = 32;

/// Plays the `bytes` at the physical address `address`, both multiples of 32, over and over.
pub fn play(bus: &mut impl Bus, address: u32, bytes: u32) {
    bus.write16(AUDIO_CONTROL, 0);
    bus.write16(AUDIO_ADDRESS_HIGH, (address >> 16) as u16);
    bus.write16(AUDIO_ADDRESS_LOW, address as u16 & !31);
    bus.write16(AUDIO_CONTROL, AUDIO_PLAY | (bytes / BLOCK) as u16 & 0x7fff);
}

/// Stops the audio DMA.
pub fn stop(bus: &mut impl Bus) {
    bus.write16(AUDIO_CONTROL, 0);
}

/// The blocks the audio DMA has yet to play of its buffer.
pub fn blocks_left(bus: &mut impl Bus) -> u32 {
    u32::from(bus.read16(AUDIO_LEFT) & 0x7fff)
}

/// Acknowledges the audio DMA's interrupt and leaves the other two as they are.
pub fn acknowledge_audio(bus: &mut impl Bus) {
    let value = bus.read16(CSR);
    bus.write16(CSR, value & !CSR_FLAGS | CSR_AUDIO_INTERRUPT);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w16};

    #[test]
    fn the_audio_dma_is_given_a_buffer_in_blocks() {
        let mut bus = Fake::new();
        play(&mut bus, 0x0012_3460, 0x2000);
        assert!(bus.wrote(&[w16(0x0c00_5036, 0), w16(0x0c00_5030, 0x12), w16(0x0c00_5032, 0x3460), w16(0x0c00_5036, 0x8100)]));
        bus.set16(AUDIO_LEFT, 0x40);
        assert_eq!(blocks_left(&mut bus), 0x40);
        bus.clear_log();
        stop(&mut bus);
        assert!(bus.wrote(&[w16(0x0c00_5036, 0)]));
    }

    #[test]
    fn an_acknowledge_leaves_the_other_flags() {
        let mut bus = Fake::new();
        bus.set16(CSR, 0x01b8);
        acknowledge_audio(&mut bus);
        assert!(bus.wrote(&[w16(0x0c00_500a, 0x0118)]));
    }
}
