//! The port of the pads and the memory cards: a queue of commands, each a run of bytes to one of
//! the sockets with as many coming back. Two pads and two memory cards may be plugged in; there are
//! no multitaps.

use std::collections::VecDeque;

use super::card::Card;

/// What the port says of a queue some device answered, and of one nothing did.
const ANSWERED: u32 = 0x1100;
const NOBODY: u32 = 0x1_d100;

/// A pad with two sticks. The buttons are the first console's in the first console's order, a bit
/// cleared while one is held.
#[derive(Debug, Clone, Copy)]
pub struct Pad {
    pub buttons: u16,
    /// The right stick and the left one, across and down, `0x80` at rest.
    pub sticks: [u8; 4],
    analog: bool,
    /// The pressures of the buttons follow the sticks.
    pressures: bool,
    configuring: bool,
    motors: [u8; 6],
}

impl Default for Pad {
    fn default() -> Self {
        Self { buttons: 0xffff, sticks: [0x80; 4], analog: false, pressures: false, configuring: false, motors: [0xff; 6] }
    }
}

impl Pad {
    /// The pad's bytes to a command's, which start with the pad's own address.
    fn answer(&mut self, sent: &[u8]) -> Vec<u8> {
        let byte = |n: usize| sent.get(n).copied().unwrap_or(0);
        let command = byte(1);
        // Only the poll and the way into the settings are for a pad outside them.
        if !self.configuring && !matches!(command, 0x42 | 0x43) {
            return vec![0xff; sent.len()];
        }
        let kind = match (self.configuring, self.analog, self.pressures) {
            (true, ..) => 0xf3,
            (_, true, true) => 0x79,
            (_, true, false) => 0x73,
            _ => 0x41,
        };
        let mut out = vec![0xff, kind, 0x5a];
        match command {
            0x43 if self.configuring => out.extend([0; 6]),
            0x42 | 0x43 => {
                out.extend(self.buttons.to_le_bytes());
                if self.analog {
                    out.extend(self.sticks);
                    if self.pressures {
                        // Right, left, up, down; triangle, circle, cross, square; the shoulders.
                        let bits = [5, 7, 4, 6, 12, 13, 14, 15, 10, 11, 8, 9];
                        out.extend(bits.map(|bit| if self.buttons >> bit & 1 == 0 { 0xff } else { 0 }));
                    }
                }
            }
            0x40 => out.extend([0, 0, 2, 0, 0, 0x5a]),
            0x41 => out.extend(if self.analog { [0xff, 0xff, 3, 0, 0, 0x5a] } else { [0; 6] }),
            0x44 => {
                self.analog = byte(3) == 1;
                self.pressures = false;
                out.extend([0; 6]);
            }
            0x45 => out.extend([3, 2, u8::from(self.analog), 2, 1, 0]),
            0x46 => out.extend(if byte(3) == 0 { [0, 0, 1, 2, 0, 0x0a] } else { [0, 0, 1, 1, 1, 0x14] }),
            0x47 => out.extend([0, 0, 2, 0, 1, 0]),
            0x4c => out.extend([0, 0, 0, if byte(3) == 0 { 4 } else { 7 }, 0, 0]),
            0x4d => {
                out.extend(self.motors);
                self.motors = std::array::from_fn(|n| byte(3 + n));
            }
            0x4f => {
                self.pressures = byte(3) | byte(4) | byte(5) != 0;
                out.extend([0, 0, 0, 0, 0, 0x5a]);
            }
            _ => out.extend([0; 6]),
        }
        if command == 0x43 {
            self.configuring = byte(3) == 1;
        }
        out.resize(sent.len(), 0);
        out
    }
}

#[derive(Default)]
pub struct Sio2 {
    pub pads: [Option<Pad>; 2],
    pub cards: [Option<Card>; 2],
    /// The commands of the queue: the socket and the length of each, to the first empty one.
    queue: [u32; 16],
    sent: VecDeque<u8>,
    answers: VecDeque<u8>,
    /// The bytes of a block, when the queue's bytes come by DMA: each command starts a new one.
    block: usize,
    answered: bool,
    /// A DMA channel waits for the answers.
    pub waited_for: bool,
}

impl Sio2 {
    pub fn set_command(&mut self, n: usize, value: u32) {
        self.queue[n] = value;
    }

    pub fn command(&self, n: usize) -> u32 {
        self.queue[n]
    }

    pub fn send(&mut self, byte: u8) {
        self.sent.push_back(byte);
    }

    /// The bytes of a DMA transfer in blocks of `block`.
    pub fn send_blocks(&mut self, bytes: &[u8], block: usize) {
        self.sent.extend(bytes);
        self.block = block;
    }

    pub fn receive(&mut self) -> u8 {
        self.answers.pop_front().unwrap_or(0xff)
    }

    pub fn status(&self) -> u32 {
        if self.answered { ANSWERED } else { NOBODY }
    }

    /// Empties both queues, as a write to the control register's reset bits does.
    pub fn reset(&mut self) {
        self.sent.clear();
        self.answers.clear();
        self.block = 0;
    }

    /// Runs the queue.
    pub fn run(&mut self) {
        self.answered = false;
        self.answers.clear();
        for command in self.queue {
            if command == 0 {
                break;
            }
            let length = (command >> 8 & 0x1ff) as usize;
            let taken = if self.block == 0 { length } else { length.next_multiple_of(self.block) };
            let mut bytes: Vec<u8> = self.sent.drain(..taken.min(self.sent.len())).collect();
            bytes.resize(length, 0);
            let socket = (command & 1) as usize;
            let answer = match bytes.first() {
                Some(0x01) => self.pads[socket].as_mut().map(|pad| pad.answer(&bytes)),
                Some(0x81) => self.cards[socket].as_mut().map(|card| card.answer(&bytes)),
                _ => None,
            };
            self.answered |= answer.is_some();
            let mut out = answer.unwrap_or_else(|| vec![0xff; length]);
            out.resize(taken, 0);
            self.answers.extend(out);
        }
        self.sent.clear();
        self.block = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(port: &mut Sio2, bytes: &[u8]) -> Vec<u8> {
        port.set_command(0, (bytes.len() as u32) << 8);
        bytes.iter().for_each(|byte| port.send(*byte));
        port.run();
        bytes.iter().map(|_| port.receive()).collect()
    }

    #[test]
    fn a_pad_says_which_buttons_are_held_and_turns_analog_when_told() {
        let mut port = Sio2 { pads: [Some(Pad { buttons: !(1 << 14), ..Pad::default() }), None], ..Sio2::default() };
        assert_eq!(ask(&mut port, &[1, 0x42, 0, 0, 0]), [0xff, 0x41, 0x5a, 0xff, 0xbf]);
        assert_eq!(port.status(), ANSWERED);
        ask(&mut port, &[1, 0x43, 0, 1, 0]);
        assert_eq!(ask(&mut port, &[1, 0x44, 0, 1, 3, 0, 0, 0, 0])[1], 0xf3);
        ask(&mut port, &[1, 0x43, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(ask(&mut port, &[1, 0x42, 0, 0, 0, 0, 0, 0, 0]), [0xff, 0x73, 0x5a, 0xff, 0xbf, 0x80, 0x80, 0x80, 0x80]);
    }

    #[test]
    fn an_empty_socket_answers_nothing() {
        let mut port = Sio2::default();
        assert_eq!(ask(&mut port, &[0x81, 0x11, 0]), [0xff; 3]);
        assert_eq!(port.status(), NOBODY);
    }
}
