//! The PSP's system controller: a small processor of its own that has the buttons, the battery, the
//! clock and the power of the other devices. The kernel sends it a packet over a serial port and
//! raises a pin; it answers with a packet and a pin of its own.
//!
//! A packet is a command, its length and its data; an answer is the state of the console's
//! switches, the length, a code and the data. Both end in a byte that makes their sum `ff`.

use std::collections::VecDeque;

/// The buttons that are down when their bit is clear, among the 32 the controller tells.
pub const BUTTONS: u32 = 0x020f_7fff;
/// The bits that are set when something is there: a memory stick.
pub const STICK: u32 = 0x0020_0000;

/// The answer to a command that was carried out.
const DONE: u8 = 0x82;
/// The switches: the console is on its supply, and no alarm rings (a clear bit does).
const SWITCHES: u8 = 0x09;
/// The battery, as it says of itself: full, 25 degrees, 4.1 V.
const CAPACITY: u32 = 1800;

/// The buttons' names with their bits.
pub const NAMES: [(&str, u32); 19] = [
    ("up", 0),
    ("right", 1),
    ("down", 2),
    ("left", 3),
    ("triangle", 4),
    ("circle", 5),
    ("cross", 6),
    ("square", 7),
    ("select", 8),
    ("l", 9),
    ("r", 10),
    ("start", 11),
    ("home", 12),
    ("hold", 13),
    ("volume-up", 16),
    ("volume-down", 17),
    ("screen", 18),
    ("note", 19),
    ("wlan", 14),
];

/// The bits of the buttons in a list like `up+circle`; a name that is none counts for nothing.
pub fn named(list: &str) -> u32 {
    NAMES
        .iter()
        .filter(|(name, _)| list.split('+').any(|word| word.trim().eq_ignore_ascii_case(name)))
        .fold(0, |all, (_, bit)| all | 1 << bit)
}

pub struct Syscon {
    received: Vec<u16>,
    answer: VecDeque<u16>,
    control: [u32; 10],
    pub scratchpad: [u8; 32],
    /// The buttons that are down, by the bits of [`BUTTONS`], and the stick's two axes.
    pub down: u32,
    pub stick: [u8; 2],
    /// Whether a memory stick is in.
    pub card: bool,
    /// The clock, in seconds from the start of 2000 as the host gives it, and the alarm.
    pub clock: u32,
    alarm: u32,
    pommel: [u16; 256],
    polestar: [u16; 256],
    /// The commands met, for a report, with how often.
    pub met: std::collections::BTreeMap<u8, u32>,
    /// The console was told to switch off or to sleep.
    pub off: bool,
}

impl Syscon {
    pub fn new(clock: u32) -> Self {
        Self {
            received: Vec::new(),
            answer: VecDeque::new(),
            control: [0; 10],
            scratchpad: [0; 32],
            down: 0,
            stick: [0x80; 2],
            card: false,
            clock,
            alarm: 0,
            pommel: [0; 256],
            polestar: [0; 256],
            met: std::collections::BTreeMap::new(),
            off: false,
        }
    }

    /// What the battery keeps while the console is off: the clock, the alarm and the memory.
    pub fn kept(&self) -> [u8; 40] {
        let mut out = [0; 40];
        out[..4].copy_from_slice(&self.clock.to_le_bytes());
        out[4..8].copy_from_slice(&self.alarm.to_le_bytes());
        out[8..].copy_from_slice(&self.scratchpad);
        out
    }

    /// Goes on from what [`kept`](Self::kept) gave, `later` seconds after.
    pub fn restore(&mut self, kept: &[u8; 40], later: u32) {
        let word = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|n| kept[at + n]));
        (self.clock, self.alarm) = (word(0).wrapping_add(later), word(4));
        self.scratchpad.copy_from_slice(&kept[8..]);
    }

    /// The buttons' word: a button that is down is a clear bit, a thing that is there a set one.
    pub fn buttons(&self) -> u32 {
        BUTTONS & !self.down | if self.card { STICK } else { 0 }
    }

    pub fn load(&mut self, at: u32) -> u32 {
        match at {
            0x08 => u32::from(self.answer.pop_front().unwrap_or(0)),
            // The sending queue is empty and takes more; the receiving one has something or not.
            0x0c => 3 | u32::from(!self.answer.is_empty()) << 2,
            0x18 => 0,
            0x00..0x28 => self.control[at as usize / 4],
            _ => 0,
        }
    }

    pub fn store(&mut self, at: u32, value: u32) {
        match at {
            0x08 => self.received.push(value as u16),
            0x00..0x28 => self.control[at as usize / 4] = value,
            _ => {}
        }
    }

    /// The kernel's pin went up: the packet is whole. Whether there is an answer to tell of.
    pub fn signalled(&mut self) -> bool {
        let packet: Vec<u8> = std::mem::take(&mut self.received).into_iter().flat_map(u16::to_be_bytes).collect();
        let Some((&command, rest)) = packet.split_first() else { return false };
        let data = rest.get(1..usize::from(*rest.first().unwrap_or(&0)).saturating_sub(1).min(rest.len())).unwrap_or(&[]);
        *self.met.entry(command).or_default() += 1;
        let said = self.answered(command, data);
        let mut out = vec![SWITCHES, said.len() as u8 + 3, DONE];
        out.extend_from_slice(&said);
        out.push(!out.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
        out.resize(16, 0xff);
        self.answer = out.chunks(2).map(|two| u16::from_be_bytes([two[0], two[1]])).collect();
        true
    }

    fn answered(&mut self, command: u8, data: &[u8]) -> Vec<u8> {
        let word = |value: u32| value.to_le_bytes().to_vec();
        let half = |value: u32| (value as u16).to_le_bytes().to_vec();
        let given = |from: usize| data.iter().skip(from).take(4).enumerate().fold(0, |sum, (n, byte)| sum | u32::from(*byte) << (8 * n));
        let first = usize::from(*data.first().unwrap_or(&0));
        match command {
            // The controller's version, of a console of the first model.
            0x01 => word(0x0003_0600),
            0x02 | 0x07 => self.buttons().to_le_bytes()[..if command == 2 { 2 } else { 4 }].to_vec(),
            0x03 => self.stick.to_vec(),
            0x05 => word(0),
            0x06 | 0x08 => {
                let mut out = self.buttons().to_le_bytes()[..if command == 6 { 2 } else { 4 }].to_vec();
                out.extend_from_slice(&self.stick);
                out
            }
            0x09 => word(self.clock),
            0x0a => word(self.alarm),
            // On the supply, with a battery in and full.
            0x0b => word(0x0000_0002),
            // Woken by the power switch, which nobody holds.
            0x0e | 0x0f => word(0x0000_0080),
            0x10 => word(0),
            0x11 => b"200412010000".to_vec(),
            0x20 => {
                self.clock = given(0);
                Vec::new()
            }
            0x22 => {
                self.alarm = given(0);
                Vec::new()
            }
            // The first byte is where in the memory, in units of the size, and the size's power.
            0x23 => {
                let (at, size) = ((first >> 2) & 31, 1 << (first & 3));
                for (n, byte) in data.iter().skip(1).take(size).enumerate() {
                    self.scratchpad[(at + n) & 31] = *byte;
                }
                Vec::new()
            }
            0x24 => {
                let (at, size) = ((first >> 2) & 31, 1 << (first & 3));
                (0..size).map(|n| self.scratchpad[(at + n) & 31]).collect()
            }
            0x35 | 0x36 => {
                self.off = true;
                Vec::new()
            }
            0x40 => word(0x0000_0103),
            0x41 => word(0),
            0x46 => word(0),
            0x48 => {
                self.pommel[first] = given(1) as u16;
                Vec::new()
            }
            0x49 => half(u32::from(self.pommel[first])),
            0x4e => {
                self.polestar[first] = given(1) as u16;
                Vec::new()
            }
            0x4f => half(u32::from(self.polestar[first])),
            0x61 => {
                let mut out = vec![0x10];
                out.extend_from_slice(&half(CAPACITY));
                out
            }
            0x62 => half(25),
            0x63 => half(4100),
            0x64 => half(0),
            0x65..=0x67 => half(CAPACITY),
            0x68 | 0x69 => half(0),
            0x6a => vec![0x10],
            0x6b => half(1),
            0x6c => word(0x0001_0203),
            0x6d..=0x72 => half(0),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(syscon: &mut Syscon, packet: &[u8]) -> Vec<u8> {
        let mut packet = packet.to_vec();
        packet.push(!packet.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
        packet.resize(16, 0xff);
        packet.chunks(2).for_each(|two| syscon.store(8, u32::from(u16::from_be_bytes([two[0], two[1]]))));
        assert!(syscon.signalled());
        let mut out = Vec::new();
        while syscon.load(0x0c) & 4 != 0 {
            out.extend_from_slice(&(syscon.load(8) as u16).to_be_bytes());
        }
        let len = usize::from(out[1]);
        assert_eq!(out[..=len].iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)), 0xff);
        out[3..len].to_vec()
    }

    #[test]
    fn the_battery_keeps_the_clock_and_the_memory() {
        let mut before = Syscon::new(1000);
        ask(&mut before, &[0x23, 4, 5 << 2, 0x77]);
        let mut after = Syscon::new(0);
        after.restore(&before.kept(), 60);
        assert_eq!((after.clock, after.scratchpad[5]), (1060, 0x77));
    }

    #[test]
    fn a_button_that_is_down_is_a_clear_bit() {
        let mut syscon = Syscon::new(0);
        syscon.down = 1 << 5;
        syscon.card = true;
        assert_eq!(ask(&mut syscon, &[8, 2]), [0xdf, 0x7f, 0x2f, 0x02, 0x80, 0x80]);
    }

    #[test]
    fn its_memory_keeps_what_is_written() {
        let mut syscon = Syscon::new(0);
        assert_eq!(ask(&mut syscon, &[0x23, 7, 0x10 << 2 | 2, 1, 2, 3, 4]), []);
        assert_eq!(ask(&mut syscon, &[0x24, 3, 0x10 << 2 | 2]), [1, 2, 3, 4]);
    }
}
