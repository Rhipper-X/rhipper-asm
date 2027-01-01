//! The RDRAM interface. The boot code sets the memory up through it before a program runs, so
//! a program only meets it to check that this was done. The registers are named here and not
//! driven.

use crate::bus::Bus;
use crate::map::RI;

/// The operating mode.
pub const MODE: u32 = RI;
/// The current control's settings.
pub const CONFIG: u32 = RI + 0x04;
/// A write loads the current control's value.
pub const CURRENT_LOAD: u32 = RI + 0x08;
/// Which signals the interface receives and sends on.
pub const SELECT: u32 = RI + 0x0c;
/// The refresh of the memory.
pub const REFRESH: u32 = RI + 0x10;
/// The latency.
pub const LATENCY: u32 = RI + 0x14;
/// The errors seen; read only.
pub const ERROR: u32 = RI + 0x18;
/// A write clears the errors.
pub const ERROR_CLEAR: u32 = RI + 0x1c;

/// What the select register holds once the boot code has set the memory up.
pub const SELECT_READY: u32 = 0x14;

/// Whether the memory has been set up: the select register is not zero.
pub fn ready(bus: &mut impl Bus) -> bool {
    bus.read(SELECT) != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn the_memory_is_ready_once_the_select_register_is_set() {
        let mut bus = Fake::new();
        assert!(!ready(&mut bus));
        bus.set(0x0470_000c, SELECT_READY);
        assert!(ready(&mut bus));
    }
}
