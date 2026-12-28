//! The USB host controller, an OHCI one with two ports and nothing plugged into either: it counts
//! its frames, says so to a driver that asks, and has no transfer to do.

/// The I/O processor's cycles in a frame, which is a millisecond.
const FRAME: u32 = 36_864;

/// The interrupts it can mark: a frame's start, and the frame number's highest bit turning over.
const FRAME_START: u32 = 1 << 2;
const NUMBER_TURNED: u32 = 1 << 5;
/// The switch of all of them.
const MASTER: u32 = 1 << 31;

/// The registers by their number.
mod register {
    pub(super) const REVISION: usize = 0;
    pub(super) const CONTROL: usize = 1;
    pub(super) const COMMAND: usize = 2;
    pub(super) const STATUS: usize = 3;
    pub(super) const ENABLE: usize = 4;
    pub(super) const DISABLE: usize = 5;
    pub(super) const COMMUNICATION: usize = 6;
    pub(super) const INTERVAL: usize = 13;
    pub(super) const NUMBER: usize = 15;
    pub(super) const HUB: usize = 18;
    pub(super) const PORT: usize = 21;
}
use register::{COMMAND, COMMUNICATION, CONTROL, DISABLE, ENABLE, HUB, INTERVAL, NUMBER, PORT, REVISION, STATUS};

/// A port's power.
const POWER: u32 = 1 << 8;

pub(super) struct Usb {
    registers: [u32; 23],
    left: u32,
}

impl Default for Usb {
    fn default() -> Self {
        let mut registers = [0; 23];
        registers[REVISION] = 0x10;
        registers[INTERVAL] = 0x2edf;
        // Two ports, their power always on.
        registers[HUB] = 0x0202;
        Self { registers, left: FRAME }
    }
}

impl Usb {
    pub(super) fn read(&self, n: usize) -> u32 {
        match n {
            DISABLE => self.registers[ENABLE],
            _ => self.registers.get(n).copied().unwrap_or(0),
        }
    }

    pub(super) fn write(&mut self, n: usize, value: u32) {
        match n {
            // A reset leaves only how the controller is to run, suspended.
            COMMAND => {
                if value & 1 != 0 {
                    *self = Self::default();
                    self.registers[CONTROL] = 3 << 6;
                }
            }
            // A one takes a mark back.
            STATUS => self.registers[STATUS] &= !value,
            ENABLE => self.registers[ENABLE] |= value,
            DISABLE => self.registers[ENABLE] &= !value,
            REVISION | NUMBER | HUB => {}
            // Of a port with nothing in it only the power can change.
            PORT..=22 => {
                if value & POWER != 0 {
                    self.registers[n] |= POWER;
                }
                if value & POWER << 1 != 0 {
                    self.registers[n] &= !POWER;
                }
            }
            _ => {
                if let Some(register) = self.registers.get_mut(n) {
                    *register = value;
                }
            }
        }
    }

    /// Lets `cycles` pass; where the number of a frame that started goes, in the memory the driver
    /// shares with the controller, and the number.
    pub(super) fn tick(&mut self, cycles: u32) -> Option<(u32, u32)> {
        if self.registers[CONTROL] >> 6 & 3 != 2 {
            return None;
        }
        if cycles < self.left {
            self.left -= cycles;
            return None;
        }
        self.left = FRAME;
        let number = self.registers[NUMBER] + 1 & 0xffff;
        self.registers[STATUS] |= FRAME_START;
        if (number ^ self.registers[NUMBER]) & 0x8000 != 0 {
            self.registers[STATUS] |= NUMBER_TURNED;
        }
        self.registers[NUMBER] = number;
        let shared = self.registers[COMMUNICATION];
        (shared != 0).then_some((shared + 0x80, number))
    }

    /// The controller asks for its interrupt.
    pub(super) fn line(&self) -> bool {
        self.registers[ENABLE] & MASTER != 0 && self.registers[ENABLE] & self.registers[STATUS] != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_marks_its_start_until_the_mark_is_taken_back() {
        let mut usb = Usb::default();
        usb.write(CONTROL, 2 << 6);
        usb.write(COMMUNICATION, 0x1000);
        usb.write(ENABLE, MASTER | FRAME_START);
        assert_eq!(usb.tick(FRAME), Some((0x1080, 1)));
        assert!(usb.line());
        usb.write(STATUS, FRAME_START);
        assert!(!usb.line());
        assert_eq!(usb.read(PORT) & 1, 0);
    }
}
