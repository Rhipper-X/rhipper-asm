//! The disc drive's controller as the I/O processor sees it, with no disc in the tray: commands
//! to the drive, which end with an interrupt, and commands to the controller beside it, which
//! keeps the clock and the console's settings and answers at once.

/// The drive's state: ready for a command, its controller started, the expansion's power on.
const READY: u8 = 0x4c;
const BUSY: u8 = 0x80;
/// The controller's answer has no more bytes.
const EMPTY: u8 = 0x40;
/// The drive's error for a disc that is not there.
const NO_DISC: u8 = 0x12;
/// The I/O processor's cycles a command of the drive takes.
const COMMAND: u32 = 4_000;
/// The controller's version, as a console sold in America has it.
const VERSION: [u8; 4] = [3, 6, 2, 0];
/// The settings the console keeps, and where the blocks a program opens start in them.
const SETTINGS: usize = 1024;
const BLOCKS: usize = 0x200;

pub struct Cdvd {
    drive: u8,
    parameters: Vec<u8>,
    left: u32,
    error: u8,
    interrupt: u8,
    command: u8,
    asked: Vec<u8>,
    answer: std::collections::VecDeque<u8>,
    settings: Vec<u8>,
    block: usize,
}

impl Default for Cdvd {
    fn default() -> Self {
        Self::new()
    }
}

impl Cdvd {
    pub fn new() -> Self {
        Self {
            drive: 0,
            parameters: Vec::new(),
            left: 0,
            error: 0,
            interrupt: 0,
            command: 0,
            asked: Vec::new(),
            answer: std::collections::VecDeque::new(),
            settings: vec![0; SETTINGS],
            block: 0,
        }
    }

    pub fn read(&mut self, register: u32) -> u8 {
        match register & 0xff {
            0x04 => self.drive,
            0x05 => {
                if self.left > 0 {
                    READY & !0x40 | BUSY
                } else {
                    READY
                }
            }
            0x06 => std::mem::take(&mut self.error),
            0x08 => self.interrupt,
            0x16 => self.command,
            0x17 => {
                if self.answer.is_empty() {
                    EMPTY
                } else {
                    0
                }
            }
            0x18 => self.answer.pop_front().unwrap_or(0),
            // The tray closed, nothing turning, no disc.
            _ => 0,
        }
    }

    pub fn write(&mut self, register: u32, value: u8) {
        match register & 0xff {
            0x04 => {
                self.drive = value;
                self.parameters.clear();
                // Reading and finding a place need a disc.
                if matches!(value, 5..=9 | 0x0e) {
                    self.error = NO_DISC;
                }
                self.left = COMMAND;
            }
            0x05 => self.parameters.push(value),
            0x08 => self.interrupt &= !value,
            0x16 => {
                self.command = value;
                let asked = std::mem::take(&mut self.asked);
                self.answer = self.control(value, &asked).into();
            }
            0x17 => self.asked.push(value),
            _ => {}
        }
    }

    /// What the controller answers to `command`: a status byte, zero for done, and its data.
    fn control(&mut self, command: u8, asked: &[u8]) -> Vec<u8> {
        let at = |n: usize| usize::from(asked.get(n).copied().unwrap_or(0));
        let zeros = |n: usize| vec![0; n];
        match command {
            0x03 => match at(0) {
                0x00 => VERSION.to_vec(),
                0x30 => zeros(2),
                0xef => vec![0, 0x0f, 0x05],
                0xfd => vec![0, 0x04, 0x12, 0x10, 0x01, 0x30],
                _ => zeros(1),
            },
            // The clock, in decimal digits: the second, minute and hour, then the day, month and
            // year. A run is the same run every time, so it stands at the BIOS's own year.
            0x08 => vec![0, 0, 0, 0x12, 0, 0x01, 0x03, 0x08],
            0x0a => {
                let from = (at(0) << 8 | at(1)) * 2 % SETTINGS;
                vec![0, self.settings[from], self.settings[from + 1]]
            }
            0x0b => {
                let to = (at(0) << 8 | at(1)) * 2 % SETTINGS;
                self.settings[to] = at(2) as u8;
                self.settings[to + 1] = at(3) as u8;
                zeros(1)
            }
            0x12 | 0x17 | 0x37 => zeros(9),
            // The two gates of a start: the DVD player's, and the ROM's own certificate.
            0x15 => vec![5],
            0x1a => vec![1],
            0x22 => zeros(10),
            0x32 => zeros(2),
            0x36 => [&[0], &VERSION[..], &[0; 10]].concat(),
            0x40 => {
                self.block = BLOCKS + at(2) * 16;
                zeros(1)
            }
            0x41 => {
                let from = self.block;
                self.block += 16;
                (from..from + 16).map(|at| self.settings.get(at).copied().unwrap_or(0)).collect()
            }
            0x42 => {
                for (n, value) in asked.iter().take(16).enumerate() {
                    if let Some(kept) = self.settings.get_mut(self.block + n) {
                        *kept = *value;
                    }
                }
                self.block += 16;
                zeros(1)
            }
            _ => zeros(1),
        }
    }

    /// Lets `cycles` pass; whether a command ended, which interrupts.
    pub fn tick(&mut self, cycles: u32) -> bool {
        if self.left == 0 {
            return false;
        }
        self.left = self.left.saturating_sub(cycles);
        if self.left == 0 {
            self.interrupt |= 1;
        }
        self.left == 0
    }
}
