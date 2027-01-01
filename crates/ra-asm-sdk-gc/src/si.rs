//! The serial interface: the four controller ports. Every register is 32 bits.
//!
//! The interface asks each enabled port for its state by itself, several times a frame: it
//! sends the port's output buffer, a command, and puts the answer in the port's two input
//! buffers. For a standard controller the command is [`POLL_COMMAND`] and the answer is the
//! buttons, the two sticks and the two triggers.

use crate::bus::Bus;
use crate::map::SI;

/// The bytes from one port's three buffers to the next port's.
pub const PORT: u32 = 12;
/// Port 0's output buffer: the command sent when the port is polled.
pub const OUT: u32 = SI;
/// Port 0's first input buffer.
pub const IN_HIGH: u32 = SI + 0x04;
/// Port 0's second input buffer.
pub const IN_LOW: u32 = SI + 0x08;
/// The poll register.
pub const POLL: u32 = SI + 0x30;
/// The control and status of a transfer through the buffer at [`BUFFER`].
pub const COMCSR: u32 = SI + 0x34;
/// The status register.
pub const SR: u32 = SI + 0x38;
/// The 128 bytes of a transfer.
pub const BUFFER: u32 = SI + 0x80;

/// The ports.
pub const PORTS: u32 = 4;

/// The command that asks a standard controller for its state with both sticks and both
/// triggers at eight bits.
pub const POLL_COMMAND: u32 = 0x0040_0300;

/// The status: a write of this copies every output buffer to where the ports are polled from.
pub const SR_COPY: u32 = 1 << 31;
/// The first input buffer: the port's last poll failed, so nothing is plugged in.
pub const IN_ERROR: u32 = 1 << 31;
/// The first input buffer: a poll failed since the status was last cleared.
pub const IN_ERROR_LATCH: u32 = 1 << 30;

/// The poll register: the ports are polled every `lines` lines, `times` times a field, and the
/// ports of `enabled`'s set bits are polled, bit 0 for port 0.
pub const fn poll(lines: u32, times: u32, enabled: u32) -> u32 {
    let ports = (enabled & 1) << 7 | (enabled & 2) << 5 | (enabled & 4) << 3 | (enabled & 8) << 1;
    (lines & 0x3ff) << 16 | (times & 0xff) << 8 | ports
}

/// The buttons of a standard controller, as the top half of the first input buffer has them.
pub mod button {
    /// The direction pad, left.
    pub const LEFT: u16 = 1 << 0;
    /// The direction pad, right.
    pub const RIGHT: u16 = 1 << 1;
    /// The direction pad, down.
    pub const DOWN: u16 = 1 << 2;
    /// The direction pad, up.
    pub const UP: u16 = 1 << 3;
    /// Z.
    pub const Z: u16 = 1 << 4;
    /// The right trigger, pressed all the way.
    pub const R: u16 = 1 << 5;
    /// The left trigger, pressed all the way.
    pub const L: u16 = 1 << 6;
    /// A.
    pub const A: u16 = 1 << 8;
    /// B.
    pub const B: u16 = 1 << 9;
    /// X.
    pub const X: u16 = 1 << 10;
    /// Y.
    pub const Y: u16 = 1 << 11;
    /// Start.
    pub const START: u16 = 1 << 12;
    /// Every button.
    pub const ALL: u16 = 0x1f7f;
}

/// A standard controller's state. A stick's byte is 128 in the middle; across it grows to the
/// right, and up and down it grows upward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pad {
    /// The [`button`] bits held.
    pub buttons: u16,
    /// The main stick, across.
    pub stick_x: u8,
    /// The main stick, up and down.
    pub stick_y: u8,
    /// The second stick, across.
    pub c_x: u8,
    /// The second stick, up and down.
    pub c_y: u8,
    /// The left trigger, 0 to 255.
    pub left: u8,
    /// The right trigger, 0 to 255.
    pub right: u8,
}

/// Has every port polled as a standard controller, twice a field.
pub fn start(bus: &mut impl Bus) {
    for port in 0..PORTS {
        bus.write32(OUT + PORT * port, POLL_COMMAND);
    }
    bus.write32(POLL, poll(0xf7, 2, 0xf));
    bus.write32(SR, SR_COPY);
}

/// The controller in `port`, 0 to 3, as it last answered, or nothing when it did not.
pub fn read(bus: &mut impl Bus, port: u32) -> Option<Pad> {
    let at = PORT * (port % PORTS);
    let high = bus.read32(IN_HIGH + at);
    if high & IN_ERROR != 0 {
        return None;
    }
    let low = bus.read32(IN_LOW + at);
    Some(Pad {
        buttons: (high >> 16) as u16 & button::ALL,
        stick_x: (high >> 8) as u8,
        stick_y: high as u8,
        c_x: (low >> 24) as u8,
        c_y: (low >> 16) as u8,
        left: (low >> 8) as u8,
        right: low as u8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w32};

    #[test]
    fn every_port_is_set_to_be_polled() {
        let mut bus = Fake::new();
        assert_eq!(poll(0xf7, 2, 0xf), 0x00f7_02f0);
        assert_eq!(poll(1, 1, 0b0101), 0x0001_01a0);
        start(&mut bus);
        assert!(bus.wrote(&[
            w32(0x0c00_6400, 0x0040_0300),
            w32(0x0c00_640c, 0x0040_0300),
            w32(0x0c00_6418, 0x0040_0300),
            w32(0x0c00_6424, 0x0040_0300),
            w32(0x0c00_6430, 0x00f7_02f0),
            w32(0x0c00_6438, 0x8000_0000),
        ]));
    }

    #[test]
    fn a_controllers_answer_is_in_its_two_input_buffers() {
        let mut bus = Fake::new();
        bus.set32(IN_HIGH + PORT, 0x1148_8075);
        bus.set32(IN_LOW + PORT, 0x7f81_20ff);
        let pad = read(&mut bus, 1).unwrap();
        assert_eq!(pad.buttons, button::START | button::A | button::L | button::UP);
        assert_eq!((pad.stick_x, pad.stick_y, pad.c_x, pad.c_y, pad.left, pad.right), (0x80, 0x75, 0x7f, 0x81, 0x20, 0xff));
        bus.set32(IN_HIGH, 0x8000_0000);
        assert_eq!(read(&mut bus, 0), None);
    }
}
