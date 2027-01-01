//! The memory stick: its slot's controller, and a stick of the later kind, whose own controller
//! takes commands and hands sectors out.
//!
//! The kernel talks to a stick in transfers, each a code with a size and then its bytes: a window on
//! the stick's registers, reads and writes through that window, a command, a page of a command's
//! data. The slot's controller can also run a command to its end by itself, with the command written
//! at one port and all its pages passed at another. A stick has blocks of sectors, and tells its make
//! in pages of attributes.

use std::collections::VecDeque;

pub const SECTOR: usize = 512;
/// The sectors in a block, and those before the volume.
const BLOCK: usize = 32;
const BEFORE: usize = 32;

/// The stick's registers: what its last command did, its kind, its connection, a command's count of
/// sectors and their first.
const ENDED: usize = 0x01;
const KIND: usize = 0x04;
const CONNECTION: usize = 0x10;
const COUNT: usize = 0x11;
const FIRST: usize = 0x13;

/// A command's end, and its wish for data.
const DONE: u8 = 0x80;
const WANTS: u8 = 0x20;
/// The command that is not known.
const REFUSED: u8 = 0x10 | DONE;

/// The controller's status: ready, the stick has asked, and a stick is there.
const READY: u16 = 0x1000;
const ASKED: u16 = 0x2000;
const THERE: u16 = 0x0020;
/// Its system register: the stick asks, the reset, and the two bits that do something once.
const ASKING: u16 = 0x4000;
const RESET: u16 = 0x8000;
const ACKNOWLEDGED: u16 = 0x0800;
const ONCE: u16 = 0x0a00;
/// The interrupt of the stick.
const TOLD: u16 = 0x0004;

const READ: u8 = 0x20;
const WRITE: u8 = 0x21;
const TELL: u8 = 0x24;
const STOP: u8 = 0x25;

pub struct Stick {
    interrupt: u16,
    command_state: u16,
    result: u16,
    transfer: u16,
    status: u16,
    system: u16,
    mode: u32,
    registers: [u8; 256],
    /// The window: where reads start and how long they are, and writes.
    window: [u8; 4],
    /// The bytes on their way out, and the ones that came in for a transfer.
    out: VecDeque<u8>,
    taken: Vec<u8>,
    /// The command that runs, the sectors it has left and its next one.
    command: u8,
    left: u32,
    sector: u32,
    /// The bytes of a command written for the controller to run.
    given: Vec<u8>,
    image: Vec<u8>,
    /// The commands met, for a report, with how often.
    pub met: std::collections::BTreeMap<u8, u32>,
    pub reads: u64,
    pub writes: u64,
}

impl Default for Stick {
    fn default() -> Self {
        let mut stick = Self {
            interrupt: 0,
            command_state: 0,
            result: 0,
            transfer: 0,
            status: 0,
            system: 0,
            mode: 0,
            registers: [0; 256],
            window: [0; 4],
            out: VecDeque::new(),
            taken: Vec::new(),
            command: 0,
            left: 0,
            sector: 0,
            given: Vec::new(),
            image: Vec::new(),
            met: std::collections::BTreeMap::new(),
            reads: 0,
            writes: 0,
        };
        stick.reset();
        stick
    }
}

/// The image of a stick with a volume of `files` on it.
pub fn formatted<'f>(megabytes: usize, files: impl Iterator<Item = (&'f str, &'f [u8])>) -> Result<Vec<u8>, String> {
    let mut image = vec![0; megabytes << 20];
    let sectors = image.len() / SECTOR - BEFORE;
    let entry = &mut image[0x1be..0x1ce];
    (entry[0], entry[4]) = (0x80, 6);
    entry[8..12].copy_from_slice(&(BEFORE as u32).to_le_bytes());
    entry[12..].copy_from_slice(&(sectors as u32).to_le_bytes());
    image[0x1fe..0x200].copy_from_slice(&[0x55, 0xaa]);
    crate::fat::format(&mut image[BEFORE * SECTOR..], BEFORE as u32, BLOCK as u32, files)?;
    Ok(image)
}

impl Stick {
    /// Puts a stick with this image in the slot.
    pub fn insert(&mut self, image: Vec<u8>) {
        self.image = image;
        self.reset();
    }

    pub fn image(&self) -> &[u8] {
        &self.image
    }

    pub fn is_there(&self) -> bool {
        !self.image.is_empty()
    }

    fn reset(&mut self) {
        self.registers = [0; 256];
        self.registers[ENDED] = DONE;
        self.registers[KIND] = 1;
        self.registers[CONNECTION] = 0x80;
        self.status = READY | if self.is_there() { THERE } else { 0 };
        (self.interrupt, self.command_state, self.result, self.system) = (0, 0, 0, 0);
        self.window = [0; 4];
        self.out.clear();
        self.taken.clear();
        self.given.clear();
        self.left = 0;
    }

    pub fn line(&self) -> bool {
        self.interrupt != 0
    }

    /// How many units a port has or takes for a device that copies.
    pub fn ready(&self, _at: u32) -> u32 {
        if self.is_there() { u32::MAX } else { 0 }
    }

    pub fn load(&mut self, at: u32, size: u32) -> u32 {
        match at {
            0x00 => u32::from(self.interrupt),
            0x04 => u32::from(self.command_state),
            0x08 => u32::from(self.result),
            0x28 => {
                if self.out.is_empty() && self.left != 0 {
                    self.page_out();
                }
                let value = self.pop(size);
                if self.out.is_empty() && self.left == 0 {
                    self.finish();
                }
                value
            }
            0x30 => u32::from(self.transfer),
            0x34 => {
                let was = self.out.len();
                let value = self.pop(size);
                if was != 0 && self.out.is_empty() && self.transfer >> 12 == 2 {
                    if self.left == 0 {
                        self.finish();
                    } else {
                        self.tell(WANTS);
                    }
                }
                value
            }
            0x38 => u32::from(self.status & !15 | u16::from(self.registers[ENDED] >> 4)),
            0x3c => u32::from(self.system),
            0x40 => self.mode,
            _ => 0,
        }
    }

    fn pop(&mut self, size: u32) -> u32 {
        (0..size).fold(0, |sum, n| sum | u32::from(self.out.pop_front().unwrap_or(0)) << (8 * n))
    }

    pub fn store(&mut self, at: u32, size: u32, value: u32) {
        let bytes = &value.to_le_bytes()[..size as usize];
        match at {
            // The first bit starts the controller's own run, which goes as the ports are used.
            0x00 => self.interrupt &= !(if value & 1 != 0 { value as u16 & !TOLD } else { value as u16 }),
            // It is never busy: what it is told is done.
            0x04 => self.command_state = value as u16 & !1,
            0x08 => self.result = value as u16,
            0x24 => {
                self.given.extend_from_slice(bytes);
                if let Some(&[command, a, b, c, d, e, f]) = self.given.get(..7) {
                    self.given.clear();
                    self.start(command, u32::from_be_bytes([0, 0, a, b]), u32::from_be_bytes([c, d, e, f]));
                }
            }
            0x28 => self.page_in(bytes),
            0x30 => self.begin(value as u16),
            0x34 => {
                if self.transfer >> 12 == 0xd {
                    self.page_in(bytes);
                } else {
                    self.taken.extend_from_slice(bytes);
                    self.take();
                }
            }
            0x38 => self.status = value as u16 & !THERE | self.status & THERE,
            0x3c => {
                let value = value as u16;
                if value & ACKNOWLEDGED != 0 {
                    self.interrupt &= !TOLD;
                }
                self.system = value & !ONCE;
                if value & RESET != 0 {
                    self.reset();
                }
            }
            0x40 => self.mode = value,
            _ => {}
        }
    }

    /// A transfer begins: one that reads has its bytes ready at once.
    fn begin(&mut self, transfer: u16) {
        self.transfer = transfer;
        self.taken.clear();
        self.status |= ASKING | READY;
        if !self.is_there() {
            // Nobody answers.
            self.status |= 0x100;
            return;
        }
        match transfer >> 12 {
            2 => {
                self.out.clear();
                self.page_out();
            }
            4 => {
                let [from, size, ..] = self.window;
                self.out = (0..usize::from(size)).map(|n| self.registers[(usize::from(from) + n) & 0xff]).collect();
            }
            7 => self.out = VecDeque::from([self.registers[ENDED]]),
            9 | 0xe => {
                self.registers[ENDED] &= !DONE;
                self.system &= !ASKING;
            }
            _ => {}
        }
    }

    /// Does what the transfer's bytes say once they are all here.
    fn take(&mut self) {
        match (self.transfer >> 12, self.taken.as_slice()) {
            (8, &[a, b, c, d, ..]) => self.window = [a, b, c, d],
            (9, &[command, a, b, c, d, e, f, ..]) => {
                self.registers[COUNT..COUNT + 6].copy_from_slice(&[a, b, c, d, e, f]);
                self.go(command);
            }
            (0xb, taken) if taken.len() >= usize::from(self.window[3]) => {
                for (n, byte) in taken[..usize::from(self.window[3])].iter().enumerate() {
                    self.registers[(usize::from(self.window[2]) + n) & 0xff] = *byte;
                }
            }
            (0xe, &[command, ..]) => self.go(command),
            _ => return,
        }
        // The bytes that fill the last word up are nothing.
        self.transfer = 0;
        self.taken.clear();
    }

    /// Runs a command on what the registers say.
    fn go(&mut self, command: u8) {
        let r = &self.registers;
        let count = u32::from_be_bytes([0, 0, r[COUNT], r[COUNT + 1]]);
        let first = u32::from_be_bytes([r[FIRST], r[FIRST + 1], r[FIRST + 2], r[FIRST + 3]]);
        self.start(command, count, first);
    }

    fn start(&mut self, command: u8, count: u32, first: u32) {
        *self.met.entry(command).or_default() += 1;
        (self.command, self.left, self.sector) = (command, 0, first);
        self.out.clear();
        self.taken.clear();
        match command {
            READ | WRITE | TELL if count != 0 => {
                self.left = count;
                self.tell(WANTS);
            }
            // Sleeping, waking, stopping: done as they are said.
            0x11 | 0x12 | STOP | READ | WRITE | TELL => self.tell(DONE),
            _ => self.tell(REFUSED),
        }
    }

    /// The stick asks: its command came to this.
    fn tell(&mut self, what: u8) {
        self.registers[ENDED] = what;
        self.status |= ASKED;
        self.system |= ASKING;
        self.interrupt |= TOLD;
    }

    fn finish(&mut self) {
        // The controller's own run ended well.
        self.result = self.result & !15 | 0x40;
        self.tell(DONE);
    }

    /// The next page of the command goes out.
    fn page_out(&mut self) {
        if self.left == 0 {
            return;
        }
        self.reads += 1;
        let attributes;
        let from = if self.command == TELL {
            attributes = self.attributes();
            attributes.as_slice()
        } else {
            self.image.as_slice()
        };
        let at = self.sector as usize * SECTOR;
        let page = from.get(at..at + SECTOR).unwrap_or(&[0; SECTOR]);
        self.out.extend(page);
        self.sector += 1;
        self.left -= 1;
    }

    /// Bytes of a page come in; a whole one is written.
    fn page_in(&mut self, bytes: &[u8]) {
        if self.left == 0 {
            return;
        }
        self.taken.extend_from_slice(bytes);
        if self.taken.len() < SECTOR {
            return;
        }
        let at = self.sector as usize * SECTOR;
        if let (WRITE, Some(to)) = (self.command, self.image.get_mut(at..at + SECTOR)) {
            to.copy_from_slice(&self.taken[..SECTOR]);
            self.writes += 1;
        }
        self.taken.clear();
        self.sector += 1;
        self.left -= 1;
        if self.left == 0 {
            self.finish();
        } else if self.transfer >> 12 == 0xd {
            self.tell(WANTS);
        }
    }

    /// The pages of attributes: a head, a table of what follows, the stick's size and make, and its
    /// shape in a disk's terms.
    fn attributes(&self) -> Vec<u8> {
        let mut out = vec![0; 2 * SECTOR];
        let blocks = (self.image.len() / SECTOR / BLOCK) as u16;
        let mut make = [0u8; 96];
        make[0] = 2;
        for (at, half) in [(2, BLOCK as u16), (4, blocks), (6, blocks), (8, SECTOR as u16), (44, SECTOR as u16)] {
            make[at..at + 2].copy_from_slice(&half.to_be_bytes());
        }
        make[51] = 1;
        let mut shape = [0u8; 16];
        for (n, half) in [(self.image.len() / SECTOR / (16 * 32)) as u16, 16, 32 * SECTOR as u16, SECTOR as u16, 32].into_iter().enumerate()
        {
            shape[2 * n..2 * n + 2].copy_from_slice(&half.to_be_bytes());
        }
        let part = |at: usize, size: usize| self.image.get(at..at + size).unwrap_or(&[]);
        // The entry of the volume in the first sector, and the volume's own head.
        let entries: [(u8, &[u8]); 4] = [(0x10, &make), (0x30, &shape), (0x20, part(0x1be, 16)), (0x21, part(BEFORE * SECTOR, 64))];
        out[..2].copy_from_slice(&[0xa5, 0xc3]);
        out[4] = entries.len() as u8;
        let mut at = 0x1a0;
        for (n, (kind, bytes)) in entries.into_iter().enumerate() {
            let entry = &mut out[16 + 12 * n..][..12];
            entry[..4].copy_from_slice(&(at as u32).to_be_bytes());
            entry[4..8].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
            entry[8] = kind;
            out[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives the stick a command in a transfer, with its count and first sector.
    fn command(stick: &mut Stick, command: u8, count: u8, first: u8) {
        stick.store(0x30, 2, 0x9007);
        stick.store(0x34, 4, u32::from_le_bytes([command, 0, count, 0]));
        stick.store(0x34, 4, u32::from_le_bytes([0, 0, first, 0]));
    }

    fn with_a_file() -> Stick {
        let mut stick = Stick::default();
        stick.insert(formatted(8, [("PSP/GAME/a.txt", &b"hello"[..])].into_iter()).unwrap());
        stick
    }

    #[test]
    fn a_window_shows_the_registers() {
        let mut stick = with_a_file();
        stick.store(0x30, 2, 0x8004);
        stick.store(0x34, 4, 0x0110_0304);
        stick.store(0x30, 2, 0x4003);
        assert_eq!(stick.load(0x34, 4) & 0xff, 1, "it is of the later kind");
    }

    #[test]
    fn a_command_ends_after_its_last_page() {
        let mut stick = with_a_file();
        command(&mut stick, READ, 2, 0);
        assert!(stick.line());
        let page = |stick: &mut Stick| -> Vec<u32> {
            stick.store(0x30, 2, 0x2200);
            (0..128).map(|_| stick.load(0x34, 4)).collect()
        };
        assert_eq!(page(&mut stick)[127] >> 16, 0xaa55);
        assert_eq!(stick.load(0x38, 2) & 15, u32::from(WANTS >> 4));
        page(&mut stick);
        assert_eq!(stick.load(0x38, 2) & 15, u32::from(DONE >> 4));
    }

    #[test]
    fn the_controller_runs_a_write_by_itself() {
        let mut stick = with_a_file();
        for byte in [WRITE, 0, 2, 0, 0, 0, 9] {
            stick.store(0x24, 1, u32::from(byte));
        }
        for n in 0..256 {
            stick.store(0x28, 4, n);
        }
        assert_eq!((stick.writes, stick.load(0x08, 2)), (2, 0x40));
        assert_eq!(stick.image()[10 * SECTOR..][..4], [128, 0, 0, 0]);
    }

    #[test]
    fn a_slot_with_nothing_in_it_times_out() {
        let mut stick = Stick::default();
        stick.store(0x30, 2, 0x7001);
        assert_eq!(stick.load(0x38, 2) & 0x100, 0x100);
    }
}
