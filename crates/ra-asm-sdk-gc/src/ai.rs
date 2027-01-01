//! The audio interface: the stream that comes off the disc, its volume and sample counter, and
//! the rate of the audio DMA that [`crate::dsp`] runs. Every register is 32 bits.

use crate::bus::Bus;
use crate::map::AI;

/// The control register.
pub const CONTROL: u32 = AI;
/// The volume of the disc's stream: the left in the low byte, the right in the next.
pub const VOLUME: u32 = AI + 0x04;
/// The samples of the disc's stream played so far.
pub const SAMPLE_COUNT: u32 = AI + 0x08;
/// The sample count at which the interface interrupts.
pub const INTERRUPT_TIMING: u32 = AI + 0x0c;

/// The control: the disc's stream plays.
pub const CONTROL_PLAY: u32 = 1 << 0;
/// The control: the disc's stream is at 48 000 samples a second, not 32 000.
pub const CONTROL_STREAM_48K: u32 = 1 << 1;
/// The control: the interface's interrupt may reach the processor.
pub const CONTROL_INTERRUPT_ENABLE: u32 = 1 << 2;
/// The control: the interface interrupts. A write of one acknowledges it.
pub const CONTROL_INTERRUPT: u32 = 1 << 3;
/// The control: the interrupt's sample count is meant.
pub const CONTROL_INTERRUPT_VALID: u32 = 1 << 4;
/// The control: the sample counter is set to zero.
pub const CONTROL_COUNTER_RESET: u32 = 1 << 5;
/// The control: the audio DMA is at 32 000 samples a second, not 48 000.
pub const CONTROL_DMA_32K: u32 = 1 << 6;

/// The rates the audio DMA can play at.
pub const RATES: [u32; 2] = [32_000, 48_000];

/// Sets the audio DMA's rate to the one of [`RATES`] nearest below `hertz`, or the lower when
/// none is, and gives that rate.
pub fn set_dma_rate(bus: &mut impl Bus, hertz: u32) -> u32 {
    let slow = hertz < RATES[1];
    let control = bus.read32(CONTROL) & !(CONTROL_DMA_32K | CONTROL_INTERRUPT | CONTROL_COUNTER_RESET);
    bus.write32(CONTROL, control | if slow { CONTROL_DMA_32K } else { 0 });
    RATES[usize::from(!slow)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w32};

    #[test]
    fn the_rate_of_the_dma_is_one_bit_of_the_control() {
        let mut bus = Fake::new();
        bus.set32(CONTROL, 0x0f);
        assert_eq!(set_dma_rate(&mut bus, 44_100), 32_000);
        assert_eq!(set_dma_rate(&mut bus, 48_000), 48_000);
        assert_eq!(set_dma_rate(&mut bus, 8000), 32_000);
        assert!(bus.wrote(&[w32(0x0c00_6c00, 0x47), w32(0x0c00_6c00, 0x07), w32(0x0c00_6c00, 0x47)]));
    }
}
