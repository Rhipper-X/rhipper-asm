//! The interface in front of a vector unit: a stream of words that are commands and their data.
//! It unpacks data into the unit's memory, loads its programs and starts them, and hands packets
//! straight to the graphics synthesizer.

use std::collections::VecDeque;

use super::front::Gs;
use super::vu::Vu;

#[derive(Default)]
pub struct Vif {
    /// The command whose data is coming, the words it still wants, and those that came.
    command: u32,
    wanted: usize,
    data: Vec<u32>,
    /// The words of the stream so far, which place an unpacked packet's data.
    cycle: (u32, u32),
    mask: u32,
    mode: u32,
    row: [u32; 4],
    column: [u32; 4],
    base: u32,
    offset: u32,
    tops: u32,
    itops: u32,
    second: bool,
    mark: u32,
    /// The words that came and wait behind what holds the stream up.
    queue: VecDeque<u32>,
    /// What holds it up, as the status register has it, with its other marks.
    held: u32,
    /// A command asked for an interrupt.
    pub calls: bool,
    /// What a command asks of the third path, for which the stream stands until it is taken.
    pub asks: Option<Ask>,
}

/// What the stream asks of the path to the synthesizer that is not its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Mask(bool),
    /// To be waited for, unless it is masked.
    End,
}

/// The status register's marks: a `mark` came; the stream was stopped, broken off, or stands
/// behind a command that interrupted; one interrupted.
const MARKED: u32 = 1 << 6;
const STOPPED: u32 = 1 << 8;
const BROKEN: u32 = 1 << 9;
const STALLED: u32 = 1 << 10;
const CALLED: u32 = 1 << 11;

/// What an interface has its unit do, in this order.
pub trait Unit {
    /// Has `words` in the program memory from the byte `at` on.
    fn load(&mut self, at: usize, words: &[u32]);
    /// Writes `data` as `unpack` has it, and returns the row as that leaves it.
    fn unpack(&mut self, unpack: Unpack, data: &[u32]) -> [u32; 4];
    /// Starts the program at the pair `at`, or goes on where the last one ended.
    fn start(&mut self, at: Option<u16>, top: u16, itop: u16);
    /// Hands quadwords straight to the synthesizer.
    fn packet(&mut self, words: &[u32]);
}

/// A unit that does everything at once.
pub struct Near<'a> {
    pub vu: &'a mut Vu,
    pub gs: &'a mut Gs,
}

impl Unit for Near<'_> {
    fn load(&mut self, at: usize, words: &[u32]) {
        load(self.vu, at, words);
    }

    fn unpack(&mut self, mut unpack: Unpack, data: &[u32]) -> [u32; 4] {
        unpack.write(data, &mut self.vu.memory);
        unpack.row
    }

    fn start(&mut self, at: Option<u16>, top: u16, itop: u16) {
        (self.vu.top, self.vu.itop) = (top, itop);
        self.vu.run(at, &mut |memory, at| kick(memory, at, |words| self.gs.gif_all(words)));
    }

    fn packet(&mut self, words: &[u32]) {
        self.gs.gif_all(words);
    }
}

pub fn load(vu: &mut Vu, at: usize, words: &[u32]) {
    let size = vu.program.len();
    vu.changed = true;
    for (n, word) in words.iter().enumerate() {
        let at = (at + 4 * n) % size;
        vu.program[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// Hands the packet at `at` of a unit's memory on, to the tag that ends it. One that ends nowhere
/// in the memory is dropped whole: the BIOS's own first program sends such a one.
pub fn kick(memory: &[u8], at: usize, mut give: impl FnMut(&[u32])) {
    let quadword = |n: usize| {
        let at = (at + 16 * n) % memory.len();
        [0, 8].map(|half| u64::from_le_bytes(memory[at + half..at + half + 8].try_into().unwrap_or_default()))
    };
    let mut length = 0;
    loop {
        let [tag, _] = quadword(length);
        let loops = (tag & 0x7fff) as usize;
        let registers = match tag >> 60 {
            0 => 16,
            n => n as usize,
        };
        length += 1 + match tag >> 58 & 3 {
            0 => loops * registers,
            1 => (loops * registers).div_ceil(2),
            _ => loops,
        };
        if length > memory.len() / 16 {
            return;
        }
        if tag & 0x8000 != 0 {
            break;
        }
    }
    let mut words = [[0; 4]; 64];
    for first in (0..length).step_by(words.len()) {
        let words = &mut words[..(length - first).min(64)];
        for (n, words) in words.iter_mut().enumerate() {
            let at = (at + 16 * (first + n)) % memory.len();
            for (word, bytes) in words.iter_mut().zip(memory[at..at + 16].as_chunks::<4>().0) {
                *word = u32::from_le_bytes(*bytes);
            }
        }
        give(words.as_flattened());
    }
}

impl Vif {
    /// Whether the stream stands, until the program lets it go on.
    pub fn waits(&self) -> bool {
        self.held & (STOPPED | BROKEN | STALLED) != 0 || self.asks.is_some()
    }

    /// Takes the words that wait, as far as nothing holds the stream up.
    pub fn go_on(&mut self, unit: &mut impl Unit) {
        while !self.waits()
            && let Some(word) = self.queue.pop_front()
        {
            self.take(word, unit);
        }
    }

    /// Takes one word of the stream, which waits while the stream stands.
    pub fn feed(&mut self, word: u32, unit: &mut impl Unit) {
        if self.waits() {
            self.queue.push_back(word);
        } else {
            self.take(word, unit);
        }
    }

    /// Takes as many of `words` as are nothing but data of the command under way, and leaves its
    /// last to [`Self::feed`]: how many that was.
    pub fn feed_data(&mut self, words: &[u32], unit: &mut impl Unit) -> usize {
        if self.wanted < 2 || self.waits() || !self.queue.is_empty() {
            return 0;
        }
        let mut count = (self.wanted - 1).min(words.len());
        if self.command >> 24 & 0x7e == 0x50 {
            if !self.data.is_empty() {
                return 0;
            }
            count &= !3;
            unit.packet(&words[..count]);
        } else {
            self.data.extend_from_slice(&words[..count]);
        }
        self.wanted -= count;
        count
    }

    /// The register at `at` of the unit's block.
    pub fn read(&self, at: u32) -> u32 {
        match at & 0x1f0 {
            0x00 => {
                let part = match (self.wanted, self.waits() && !self.queue.is_empty()) {
                    (0, false) => 0,
                    (0, true) => 2,
                    _ => 1,
                };
                self.held | part | (self.queue.len().div_ceil(4).min(16) as u32) << 24
            }
            0x30 => self.mark,
            0x40 => self.cycle.0 | self.cycle.1 << 8,
            0x50 => self.mode,
            0x70 => self.mask,
            0x80 => self.command,
            0x90 => self.itops,
            0xa0 => self.base,
            0xb0 => self.offset,
            0xc0 => self.tops,
            at @ 0x100..=0x130 => self.row[(at >> 4 & 3) as usize],
            at @ 0x140..=0x170 => self.column[(at >> 4 & 3) as usize],
            _ => 0,
        }
    }

    /// Writes the register at `at`; what stood may go on.
    pub fn write(&mut self, at: u32, value: u32, unit: &mut impl Unit) {
        match at & 0x1f0 {
            0x10 => {
                if value & 1 != 0 {
                    *self = Self { row: self.row, column: self.column, ..Self::default() };
                }
                if value & 2 != 0 {
                    self.held |= BROKEN;
                }
                if value & 4 != 0 {
                    self.held |= STOPPED;
                }
                if value & 8 != 0 {
                    self.held &= MARKED;
                    self.go_on(unit);
                }
            }
            0x30 => {
                self.mark = value & 0xffff;
                self.held &= !MARKED;
            }
            0x40 => self.cycle = (value & 0xff, value >> 8 & 0xff),
            0x50 => self.mode = value & 3,
            0x70 => self.mask = value,
            at @ 0x100..=0x130 => self.row[(at >> 4 & 3) as usize] = value,
            at @ 0x140..=0x170 => self.column[(at >> 4 & 3) as usize] = value,
            _ => {}
        }
    }

    fn take(&mut self, word: u32, unit: &mut impl Unit) {
        if self.wanted == 0 {
            self.command = word;
            self.wanted = self.length(word);
        } else {
            self.data.push(word);
            self.wanted -= 1;
            // A packet for the synthesizer goes on as it comes.
            if self.command >> 24 & 0x7e == 0x50 && self.data.len() == 4 {
                unit.packet(&self.data);
                self.data.clear();
            }
        }
        if self.wanted == 0 {
            let data = std::mem::take(&mut self.data);
            self.run(&data, unit);
            self.data = data;
            self.data.clear();
            if self.command >> 31 != 0 {
                self.calls = true;
                // The stream stands behind any command that interrupts but a `mark`.
                self.held |= CALLED | if self.command >> 24 & 0x7f == 0x07 { 0 } else { STALLED };
            }
        }
    }

    /// The words of data behind a command.
    fn length(&self, command: u32) -> usize {
        let count = |n: u32, zero: usize| if n == 0 { zero } else { n as usize };
        let num = count(command >> 16 & 0xff, 256);
        match command >> 24 & 0x7f {
            0x20 => 1,
            0x30 | 0x31 => 4,
            0x4a => num * 2,
            0x50 | 0x51 => count(command & 0xffff, 0x1_0000) * 4,
            code @ 0x60..=0x7f => {
                let (cl, wl) = self.cycles();
                // With more to write than there is, only the first of each cycle have data.
                let vectors = if wl <= cl { num } else { num / wl * cl + (num % wl).min(cl) };
                (vectors * bits(code)).div_ceil(32)
            }
            _ => 0,
        }
    }

    fn cycles(&self) -> (usize, usize) {
        let whole = |n: u32| if n == 0 { 256 } else { n as usize };
        (self.cycle.0 as usize, whole(self.cycle.1))
    }

    fn run(&mut self, data: &[u32], unit: &mut impl Unit) {
        let immediate = self.command & 0xffff;
        let four = |data: &[u32]| [data[0], data[1], data[2], data[3]];
        match self.command >> 24 & 0x7f {
            0x01 => self.cycle = (immediate & 0xff, immediate >> 8),
            0x02 => {
                self.offset = immediate & 0x3ff;
                self.second = false;
                self.tops = self.base;
            }
            0x03 => self.base = immediate & 0x3ff,
            0x04 => self.itops = immediate & 0x3ff,
            0x05 => self.mode = immediate & 3,
            0x06 => self.asks = Some(Ask::Mask(immediate & 0x8000 != 0)),
            0x13 => self.asks = Some(Ask::End),
            0x07 => {
                self.mark = immediate;
                self.held |= MARKED;
            }
            0x14 | 0x15 => self.start(Some(immediate as u16), unit),
            0x17 => self.start(None, unit),
            0x20 => self.mask = data[0],
            0x30 => self.row = four(data),
            0x31 => self.column = four(data),
            0x4a => unit.load(immediate as usize * 8, data),
            0x60..=0x7f => self.row = unit.unpack(self.unpacking(), data),
            _ => {}
        }
    }

    fn start(&mut self, at: Option<u16>, unit: &mut impl Unit) {
        let (top, itop) = (self.tops as u16, self.itops as u16);
        // The two halves of the memory change places.
        self.second = !self.second;
        self.tops = self.base + if self.second { self.offset } else { 0 };
        unit.start(at, top, itop);
    }

    /// The write to the unit's memory that the command under way is.
    fn unpacking(&self) -> Unpack {
        let (cl, wl) = self.cycles();
        Unpack {
            command: self.command,
            at: (self.command & 0x3ff) as usize + if self.command & 1 << 15 != 0 { self.tops as usize } else { 0 },
            cl,
            wl,
            mask: self.mask,
            mode: self.mode,
            row: self.row,
            column: self.column,
        }
    }
}

/// Packed vectors on their way to a unit's memory, with all that says how they go in.
#[derive(Debug, Clone, Copy)]
pub struct Unpack {
    command: u32,
    at: usize,
    cl: usize,
    wl: usize,
    mask: u32,
    mode: u32,
    /// What is added, or written in place of the data; some modes keep the sums in it.
    pub row: [u32; 4],
    column: [u32; 4],
}

impl Unpack {
    /// Whether the row is another one afterwards.
    pub fn sums(&self) -> bool {
        self.mode >= 2
    }

    /// Writes the vectors of `data`.
    pub fn write(&mut self, data: &[u32], memory: &mut [u8]) {
        let (cl, wl, mut at) = (self.cl, self.wl, self.at);
        let code = self.command >> 24 & 0x7f;
        let count = match self.command >> 16 & 0xff {
            0 => 256,
            n => n as usize,
        };
        let unsigned = self.command & 1 << 14 != 0;
        let (parts, width) = ((code >> 2 & 3) as usize + 1, [4, 2, 1, 2][(code & 3) as usize]);
        let five = code & 0xf == 0xf;
        // Elements are at multiples of their width, so each is in one word.
        let bits_at = |from: usize| data.get(from / 4).copied().unwrap_or(0) >> (8 * (from % 4));
        let element = |n: usize| {
            let part = bits_at(n * width);
            match (width, unsigned) {
                (4, _) => part,
                (2, true) => part & 0xffff,
                (2, false) => i32::from(part as i16).cast_unsigned(),
                (_, true) => part & 0xff,
                (_, false) => i32::from(part as i8).cast_unsigned(),
            }
        };
        let (mut taken, mut step) = (0, 0);
        let mut vector = [0; 4];
        for _ in 0..count {
            if wl <= cl || step < cl {
                vector = if five {
                    let word = bits_at(2 * taken) & 0xffff;
                    [word << 3 & 0xf8, word >> 2 & 0xf8, word >> 7 & 0xf8, word >> 8 & 0x80]
                } else {
                    let part = |n: usize| element(taken * parts + n);
                    match parts {
                        1 => [part(0); 4],
                        2 => [part(0), part(1), part(0), part(1)],
                        _ => [part(0), part(1), part(2), part(3)],
                    }
                };
                taken += 1;
            }
            self.place(at, vector, step.min(3), code & 0x10 != 0, five, memory);
            at += 1;
            step += 1;
            if step >= wl {
                step = 0;
                at += cl.saturating_sub(wl);
            }
        }
    }

    /// Writes one vector, each lane its data, the row's, the column's or nothing.
    fn place(&mut self, at: usize, vector: [u32; 4], step: usize, masked: bool, plain: bool, memory: &mut [u8]) {
        let at = at * 16 % memory.len();
        if !masked && (plain || self.mode == 0) {
            for (into, value) in memory[at..at + 16].as_chunks_mut::<4>().0.iter_mut().zip(vector) {
                *into = value.to_le_bytes();
            }
            return;
        }
        for (lane, value) in vector.into_iter().enumerate() {
            let choice = if masked { self.mask >> (8 * step + 2 * lane) & 3 } else { 0 };
            let value = match choice {
                0 if plain || self.mode == 0 => value,
                0 => {
                    let sum = if self.mode == 3 { value } else { value.wrapping_add(self.row[lane]) };
                    if self.mode >= 2 {
                        self.row[lane] = sum;
                    }
                    sum
                }
                1 => self.row[lane],
                2 => self.column[step],
                _ => continue,
            };
            memory[at + 4 * lane..at + 4 * lane + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
}

/// The bits of one packed vector.
fn bits(code: u32) -> usize {
    if code & 0xf == 0xf { 16 } else { ((code >> 2 & 3) as usize + 1) * (32 >> (code & 3)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(vu: &Vu, quadword: usize, lane: usize) -> u32 {
        let at = quadword * 16 + lane * 4;
        u32::from_le_bytes(vu.memory[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn data_is_unpacked_with_its_sign_and_its_gaps() {
        let (mut vif, mut vu, mut gs) = (Vif::default(), Vu::new(0x4000), Gs::new());
        // `stcycl 2, 1`, then two `v2-16` vectors at quadword 3.
        for word in [0x0100_0102, 0x6502_0003, 0xffff_0001, 0x0004_0003] {
            vif.feed(word, &mut Near { vu: &mut vu, gs: &mut gs });
        }
        assert_eq!((word(&vu, 3, 0), word(&vu, 3, 1)), (1, u32::MAX));
        assert_eq!((word(&vu, 4, 0), word(&vu, 5, 0), word(&vu, 5, 1)), (0, 3, 4));
    }

    #[test]
    fn the_stream_stands_behind_a_command_that_interrupts() {
        let (mut vif, mut vu, mut gs) = (Vif::default(), Vu::new(0x4000), Gs::new());
        let mut unit = Near { vu: &mut vu, gs: &mut gs };
        // `itop 1` that interrupts, then `itop 2`.
        for word in [0x8400_0001, 0x0400_0002] {
            vif.feed(word, &mut unit);
        }
        assert!(vif.calls && vif.waits());
        assert_eq!((vif.itops, vif.read(0) & (CALLED | STALLED)), (1, CALLED | STALLED));
        vif.write(0x10, 8, &mut unit);
        assert_eq!((vif.itops, vif.read(0)), (2, 0));
    }

    #[test]
    fn a_start_turns_the_two_buffers_over() {
        let (mut vif, mut vu, mut gs) = (Vif::default(), Vu::new(0x4000), Gs::new());
        // A program of one pair, the end's mark in both.
        for word in [0x0300_0010, 0x0200_0100, 0x4a02_0000, 0, 0x4000_02ff, 0, 0x4000_02ff, 0x1400_0000] {
            vif.feed(word, &mut Near { vu: &mut vu, gs: &mut gs });
        }
        assert_eq!((vu.top, vif.tops), (0x10, 0x110));
    }
}
