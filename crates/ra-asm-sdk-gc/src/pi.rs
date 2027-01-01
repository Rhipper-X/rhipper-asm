//! The processor interface: where every device's interrupt comes together, the reset, and the
//! processor's end of the graphics FIFO. Every register is 32 bits.

use crate::bus::Bus;
use crate::map::PI;

/// The interrupts that wait, one bit a device. A device's bit clears when its own register is
/// acknowledged; the bits of the reset switch and the error are cleared by a write of one here.
pub const INTSR: u32 = PI;
/// The interrupt mask: a set bit lets its interrupt through.
pub const INTMR: u32 = PI + 0x04;
/// The graphics FIFO's first address.
pub const FIFO_BASE: u32 = PI + 0x0c;
/// The graphics FIFO's last address.
pub const FIFO_END: u32 = PI + 0x10;
/// Where in the graphics FIFO the processor writes next.
pub const FIFO_WRITE: u32 = PI + 0x14;
/// The reset register.
pub const RESET: u32 = PI + 0x24;

/// The bits of the interrupt registers.
pub mod interrupt {
    /// The graphics processor met an error.
    pub const ERROR: u32 = 1 << 0;
    /// The reset switch.
    pub const RESET_SWITCH: u32 = 1 << 1;
    /// The disc interface.
    pub const DI: u32 = 1 << 2;
    /// The serial interface.
    pub const SI: u32 = 1 << 3;
    /// The external interface.
    pub const EXI: u32 = 1 << 4;
    /// The audio interface.
    pub const AI: u32 = 1 << 5;
    /// The DSP interface.
    pub const DSP: u32 = 1 << 6;
    /// The memory interface.
    pub const MEM: u32 = 1 << 7;
    /// The video interface.
    pub const VI: u32 = 1 << 8;
    /// The pixel engine's token.
    pub const PE_TOKEN: u32 = 1 << 9;
    /// The pixel engine's finish.
    pub const PE_FINISH: u32 = 1 << 10;
    /// The command processor.
    pub const CP: u32 = 1 << 11;
    /// The debugger.
    pub const DEBUG: u32 = 1 << 12;
    /// The high-speed port.
    pub const HSP: u32 = 1 << 13;
}

/// The interrupts that wait.
pub fn pending(bus: &mut impl Bus) -> u32 {
    bus.read32(INTSR)
}

/// Lets the interrupts of `mask`'s set bits through and holds the others back.
pub fn set_mask(bus: &mut impl Bus, mask: u32) {
    bus.write32(INTMR, mask);
}

/// Resets the console. `code` is kept for the boot ROM to see after the reset.
pub fn reset(bus: &mut impl Bus, code: u32) {
    bus.write32(RESET, 3);
    bus.write32(RESET, code << 3);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w32};

    #[test]
    fn the_mask_the_status_and_the_reset() {
        let mut bus = Fake::new();
        set_mask(&mut bus, interrupt::VI | interrupt::AI);
        bus.set32(INTSR, 0x100);
        assert_eq!(pending(&mut bus), interrupt::VI);
        reset(&mut bus, 1);
        assert!(bus.wrote(&[w32(0x0c00_3004, 0x120), w32(0x0c00_3024, 3), w32(0x0c00_3024, 8)]));
    }
}
