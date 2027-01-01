//! The PSP's disc drive as the processor talks to it: a packet device behind the registers of an ATA
//! bus. There is no disc in it, and it says so.
//!
//! A command of twelve bytes is written through the data register once the drive asks for it, what it
//! gives is read the same way, and the drive asks for an interrupt after each step until its status
//! is read.

use std::collections::VecDeque;

/// The registers' places. The status is read at two, of which one sees to the interrupt.
mod at {
    pub(super) const DATA: u32 = 0;
    pub(super) const ERROR: u32 = 1;
    pub(super) const REASON: u32 = 2;
    pub(super) const NUMBER: u32 = 3;
    pub(super) const COUNT_LOW: u32 = 4;
    pub(super) const COUNT_HIGH: u32 = 5;
    pub(super) const DEVICE: u32 = 6;
    pub(super) const COMMAND: u32 = 7;
    pub(super) const CONTROL: u32 = 14;
}

/// The status: there was an error, a transfer is due, the drive is ready.
const ERROR: u8 = 1;
const DUE: u8 = 8;
const READY: u8 = 0x40;
/// What a transfer is: a command, or data, and to the processor.
const IS_COMMAND: u8 = 1;
const TO_PROCESSOR: u8 = 2;
/// The control register: no interrupts, and the reset.
const SILENT: u8 = 2;
const RESET: u8 = 4;
/// The bytes of a command.
const PACKET: usize = 12;

/// Why a command failed: the key, and the code that says more.
type Sense = (u8, u8);
const FINE: Sense = (0, 0);
const NO_DISC: Sense = (2, 0x3a);
const UNKNOWN: Sense = (5, 0x20);

pub struct Disc {
    /// The registers as the processor wrote them or the drive left them.
    registers: [u8; 8],
    control: u8,
    /// The command's bytes so far, while the drive waits for them.
    packet: Option<Vec<u8>>,
    /// What is left to be read.
    data: VecDeque<u8>,
    sense: Sense,
    asks: bool,
}

impl Default for Disc {
    fn default() -> Self {
        let mut disc = Self { registers: [0; 8], control: 0, packet: None, data: VecDeque::new(), sense: FINE, asks: false };
        disc.reset();
        disc
    }
}

impl Disc {
    pub fn line(&self) -> bool {
        self.asks && self.control & SILENT == 0
    }

    /// Leaves in the registers what says that this is a packet device.
    fn reset(&mut self) {
        let device = self.registers[at::DEVICE as usize] & 0x10;
        self.registers = [0, 1, 1, 1, 0x14, 0xeb, device, READY];
        (self.packet, self.sense, self.asks) = (None, FINE, false);
        self.data.clear();
    }

    fn set(&mut self, at: u32, value: u8) {
        self.registers[at as usize] = value;
    }

    /// Ends a command.
    fn end(&mut self, sense: Sense) {
        self.sense = sense;
        self.set(at::ERROR, sense.0 << 4);
        self.set(at::REASON, IS_COMMAND | TO_PROCESSOR);
        self.set(at::COMMAND, READY | if sense == FINE { 0 } else { ERROR });
        self.asks = true;
    }

    /// Has the processor read this.
    fn give(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return self.end(FINE);
        }
        self.data = bytes.iter().copied().collect();
        self.set(at::ERROR, 0);
        self.set(at::REASON, TO_PROCESSOR);
        self.set(at::COUNT_LOW, bytes.len() as u8);
        self.set(at::COUNT_HIGH, (bytes.len() >> 8) as u8);
        self.set(at::COMMAND, READY | DUE);
        self.asks = true;
    }

    fn command(&mut self, command: u8) {
        self.asks = false;
        match command {
            // Device reset.
            0x08 => self.reset(),
            // A command follows. The drive does not ask for an interrupt here.
            0xa0 => {
                self.packet = Some(Vec::with_capacity(PACKET));
                self.set(at::ERROR, 0);
                self.set(at::REASON, IS_COMMAND);
                self.set(at::COMMAND, READY | DUE);
            }
            // Identify: a packet device for discs, commands of twelve bytes, and nothing else said.
            0xa1 => {
                let mut told = [0; 512];
                told[..2].copy_from_slice(&0x8580u16.to_le_bytes());
                self.give(&told);
            }
            // The settings: the way to transfer.
            0xef => self.end(FINE),
            _ => self.end(UNKNOWN),
        }
    }

    /// Does a whole command.
    fn perform(&mut self, packet: &[u8]) {
        let room = |high: usize| usize::from(packet[high]) << 8 | usize::from(packet[high + 1]);
        let cut = |bytes: &[u8], room: usize| bytes[..bytes.len().min(room)].to_vec();
        match packet[0] {
            // Why the last one failed.
            0x03 => {
                let mut told = [0; 18];
                (told[0], told[2], told[7], told[12]) = (0x70, self.sense.0, 10, self.sense.1);
                self.sense = FINE;
                self.give(&cut(&told, packet[4].into()));
            }
            // What it is: a disc drive whose disc comes out.
            0x12 => {
                let mut told = [b' '; 36];
                told[..8].copy_from_slice(&[5, 0x80, 0, 0x32, 31, 0, 0, 0]);
                self.give(&cut(&told, packet[4].into()));
            }
            // What happened to the disc: nothing, and there is none.
            0x4a => self.give(&cut(&[0, 6, 4, 0x10, 0, 0, 0, 0], room(7))),
            // Start or stop turning; lock the tray.
            0x1b | 0x1e => self.end(FINE),
            // Whether it is ready; the size; read; the table of what is on the disc; its structure.
            0x00 | 0x25 | 0x28 | 0x43 | 0xa8 | 0xad => self.end(NO_DISC),
            _ => self.end(UNKNOWN),
        }
    }

    pub fn load(&mut self, at: u32, size: u32) -> u32 {
        match at {
            at::DATA => {
                let value = (0..size).fold(0, |sum, n| sum | u32::from(self.data.pop_front().unwrap_or(0)) << (8 * n));
                if self.data.is_empty() && self.registers[at::REASON as usize] == TO_PROCESSOR {
                    self.end(self.sense);
                }
                value
            }
            at::COMMAND => {
                self.asks = false;
                self.registers[at as usize].into()
            }
            at::CONTROL => self.registers[at::COMMAND as usize].into(),
            _ => self.registers.get(at as usize).copied().unwrap_or(0).into(),
        }
    }

    pub fn store(&mut self, at: u32, size: u32, value: u32) {
        match at {
            at::DATA => {
                let Some(mut packet) = self.packet.take() else { return };
                packet.extend(&value.to_le_bytes()[..size as usize]);
                if packet.len() < PACKET {
                    self.packet = Some(packet);
                } else {
                    self.perform(&packet);
                }
            }
            at::COMMAND => self.command(value as u8),
            at::CONTROL => {
                if self.control & !(value as u8) & RESET != 0 {
                    self.reset();
                }
                self.control = value as u8;
            }
            at::ERROR | at::REASON | at::NUMBER | at::COUNT_LOW | at::COUNT_HIGH | at::DEVICE => self.set(at, value as u8),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends a command, and reads what it gives.
    fn ask(disc: &mut Disc, packet: [u8; PACKET]) -> (u32, Vec<u8>) {
        disc.store(at::COMMAND, 1, 0xa0);
        assert_eq!((disc.load(at::REASON, 1), disc.load(at::CONTROL, 1), disc.line()), (1, 0x48, false));
        for two in packet.chunks(2) {
            disc.store(at::DATA, 2, u16::from_le_bytes([two[0], two[1]]).into());
        }
        let mut told = Vec::new();
        while disc.load(at::CONTROL, 1) & u32::from(DUE) != 0 {
            told.extend((disc.load(at::DATA, 2) as u16).to_le_bytes());
        }
        assert!(disc.line());
        let status = disc.load(at::COMMAND, 1);
        assert!(!disc.line(), "reading the status sees to it");
        (status, told)
    }

    #[test]
    fn after_a_reset_it_says_what_it_is() {
        let mut disc = Disc::default();
        disc.store(at::NUMBER, 1, 9);
        disc.store(at::CONTROL, 1, 4);
        disc.store(at::CONTROL, 1, 0);
        assert_eq!([2, 3, 4, 5].map(|at| disc.load(at, 1)), [1, 1, 0x14, 0xeb]);
    }

    #[test]
    fn a_failed_command_says_why_when_asked() {
        let mut disc = Disc::default();
        assert_eq!(ask(&mut disc, [0; PACKET]), (0x41, vec![]));
        let why = [3, 0, 0, 0, 18, 0, 0, 0, 0, 0, 0, 0];
        let (status, told) = ask(&mut disc, why);
        assert_eq!((status, told.len(), told[2], told[12]), (0x40, 18, 2, 0x3a));
        assert_eq!(ask(&mut disc, why).1[2], 0, "once");
    }
}
