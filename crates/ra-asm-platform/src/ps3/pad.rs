//! The pads, as the kernel gives them to the program that reads them for all the others: a pad
//! is opened by its port, asked what it is, and read as the words a program gets of it.

use super::kernel::errors::EFAULT;
use super::kernel::{Kernel, failed};

/// The buttons, as bits of what the host holds down: the first eight are the pad's first word
/// of buttons, the next eight its second.
pub mod button {
    pub const SELECT: u16 = 1 << 0;
    pub const START: u16 = 1 << 3;
    pub const UP: u16 = 1 << 4;
    pub const RIGHT: u16 = 1 << 5;
    pub const DOWN: u16 = 1 << 6;
    pub const LEFT: u16 = 1 << 7;
    pub const L2: u16 = 1 << 8;
    pub const R2: u16 = 1 << 9;
    pub const L1: u16 = 1 << 10;
    pub const R1: u16 = 1 << 11;
    pub const TRIANGLE: u16 = 1 << 12;
    pub const CIRCLE: u16 = 1 << 13;
    pub const CROSS: u16 = 1 << 14;
    pub const SQUARE: u16 = 1 << 15;
}

/// The buttons whose pressure a pad tells, in the order it tells them.
const PRESSED: [u16; 12] = [
    button::RIGHT,
    button::LEFT,
    button::UP,
    button::DOWN,
    button::TRIANGLE,
    button::CIRCLE,
    button::CROSS,
    button::SQUARE,
    button::L1,
    button::R1,
    button::L2,
    button::R2,
];

/// The words of a pad's state.
const WORDS: usize = 24;

#[derive(Debug, Default)]
pub struct Pads {
    /// What is held down on the pad in the first port.
    pub held: u16,
    opened: u32,
}

impl Pads {
    /// The pad's state as a program reads it: what it is, the two words of buttons, the sticks at
    /// rest, each button's pressure, and the sensors at rest.
    fn words(&self) -> [u16; WORDS] {
        let mut words = [0; WORDS];
        words[1] = 0x70 | (WORDS as u16 / 2);
        words[2] = self.held & 0xff;
        words[3] = self.held >> 8;
        words[4..8].fill(0x80);
        for (word, button) in words[8..20].iter_mut().zip(PRESSED) {
            *word = if self.held & button != 0 { 0xff } else { 0 };
        }
        words[20..24].fill(0x200);
        words
    }
}

/// The kind of read this system software's own pad library makes: the words, counted in bytes.
const ALL: u64 = 0xff;

impl Kernel {
    /// The pad manager's calls, 500 to 514.
    pub(super) fn pad_call(&mut self, number: u64, a: &[u64; 8]) -> u64 {
        match number {
            500 => {
                if a[2] == 0 {
                    return failed(EFAULT);
                }
                self.pads.opened += 1;
                self.memory.set_u32(a[2] as u32, 0xff + self.pads.opened);
                0
            }
            502 => {
                if a[2] == 0 {
                    return failed(EFAULT);
                }
                if a[1] != 2 && a[1] != 0x81 && a[1] != ALL {
                    return 0;
                }
                let count = (a[3] as usize).min(WORDS);
                for (n, word) in self.pads.words().into_iter().take(count).enumerate() {
                    self.memory.store(a[2] as u32 + n as u32 * 2, word.to_be_bytes());
                }
                if a[1] == 0x81 { count as u64 } else { count as u64 * 2 }
            }
            503 => {
                // Who made the pad and which of theirs it is, and then what it can do.
                if a[1] == 2 || a[1] == 5 {
                    self.memory.write(a[2] as u32, &[0x05, 0x4c, 0x02, 0x68]);
                }
                if a[1] == 2 {
                    self.memory.write(a[2] as u32 + 4, &[1, 2, 2, 0, 0, 0, 0, 0, 0, 0, 8, 3, 0x50, 0, 0, 0x1c, 0x1f]);
                }
                0
            }
            // The program that asks has the pads, and is the system's.
            510 | 512 => 1,
            _ => 0,
        }
    }
}
