//! The devices of the I/O processor's side: its memory, its interrupt controller, its two banks of
//! DMA channels, its counters, and what they reach: the disc drive, the port of the pads and the
//! memory cards, the USB ports and the sound processor.

use std::collections::BTreeMap;

use super::cdvd::Cdvd;
use super::native::Watch;
use super::sio2::Sio2;
use super::spu2::Spu2;
use super::usb::Usb;

pub const RAM: usize = 2 << 20;

/// The interrupt controller's lines.
pub mod line {
    pub const VBLANK_START: u32 = 1;
    pub const SBUS: u32 = 1 << 1;
    pub const CDVD: u32 = 1 << 2;
    pub const DMA: u32 = 1 << 3;
    pub const SPU: u32 = 1 << 9;
    pub const VBLANK_END: u32 = 1 << 11;
    pub const SIO2: u32 = 1 << 17;
    pub const USB: u32 = 1 << 22;
    /// The six counters'.
    pub const COUNTERS: [u32; 6] = [1 << 4, 1 << 5, 1 << 6, 1 << 14, 1 << 15, 1 << 16];
}

/// The DMA channels with a part here.
pub const DISC: usize = 3;
pub const SPU_0: usize = 4;
pub const SPU_1: usize = 7;
pub const SIF0: usize = 9;
pub const SIF1: usize = 10;
pub const SIO2_IN: usize = 11;
pub const SIO2_OUT: usize = 12;

/// A channel runs.
pub const BUSY: u32 = 1 << 24;

#[derive(Debug, Clone, Copy, Default)]
pub struct Channel {
    pub address: u32,
    pub blocks: u32,
    pub control: u32,
    pub tag: u32,
}

#[derive(Debug, Clone, Copy)]
struct Counter {
    count: u64,
    mode: u32,
    target: u32,
    fraction: u32,
    /// The one interrupt of a counter that does not repeat went.
    fired: bool,
}

pub struct Drivers {
    pub ram: Vec<u8>,
    /// The words of it compiled code was made from, for the writes that change them.
    pub(super) watch: Watch,
    scratchpad: [u8; 1024],
    pub stat: u32,
    pub mask: u32,
    pub enabled: u32,
    pub dma: [Channel; 13],
    /// The two banks' interrupt registers.
    dma_interrupt: [u32; 2],
    /// Transfers that end: the cycles left and the channel.
    ending: Vec<(u32, usize)>,
    counters: [Counter; 6],
    pub cdvd: Cdvd,
    pub sio2: Sio2,
    pub spu: Spu2,
    usb: Usb,
    /// The registers that only keep what is written, by address.
    kept: BTreeMap<u32, u32>,
    /// What the processor's programs print.
    pub text: Vec<u8>,
    /// The Emotion Engine's interrupt from this side was asked for.
    pub calls: bool,
}

impl Default for Drivers {
    fn default() -> Self {
        Self::new()
    }
}

/// `size` bytes of `memory` at `at` as a number.
pub fn get(memory: &[u8], at: usize, size: usize) -> u32 {
    memory[at..at + size].iter().rev().fold(0, |out, &byte| out << 8 | u32::from(byte))
}

pub fn put(memory: &mut [u8], at: usize, size: usize, value: u32) {
    memory[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
}

impl Drivers {
    pub fn new() -> Self {
        Self {
            ram: vec![0; RAM],
            watch: Watch::of(RAM as u64),
            scratchpad: [0; 1024],
            stat: 0,
            mask: 0,
            enabled: 0,
            dma: [Channel::default(); 13],
            dma_interrupt: [0; 2],
            ending: Vec::new(),
            counters: [Counter { count: 0, mode: 0x400, target: 0, fraction: 0, fired: false }; 6],
            cdvd: Cdvd::new(),
            sio2: Sio2::default(),
            spu: Spu2::new(),
            usb: Usb::default(),
            kept: BTreeMap::new(),
            text: Vec::new(),
            calls: false,
        }
    }

    pub fn line(&self) -> bool {
        self.enabled & 1 != 0 && self.stat & self.mask != 0
    }

    /// Writes `size` bytes of the RAM.
    #[inline]
    pub fn write_ram(&mut self, at: u32, size: u32, value: u32) {
        let at = at & (RAM as u32 - 1);
        self.watch.write(at, size);
        put(&mut self.ram, at as usize, size as usize, value);
    }

    #[inline]
    pub fn load(&mut self, at: u32, size: u32) -> u32 {
        let bytes = size as usize;
        match at {
            0..=0x007f_ffff => get(&self.ram, at as usize & (RAM - 1), bytes),
            0x1f80_0000..=0x1f80_03ff => get(&self.scratchpad, at as usize & 0x3ff, bytes),
            0x1f40_2000..=0x1f40_20ff => u32::from(self.cdvd.read(at)),
            0x1f80_8264 => u32::from(self.sio2.receive()),
            0x1f80_1000..=0x1f80_ffff | 0x1f90_0000..=0x1f90_ffff => {
                let (word, shift) = (at & !3, 8 * (at & 3));
                let value = self.register(word) >> shift;
                if size == 4 { value } else { value & ((1 << (8 * size)) - 1) }
            }
            _ => 0,
        }
    }

    /// The register at `at`, a word's address.
    fn register(&mut self, at: u32) -> u32 {
        match at {
            0x1f80_1070 => self.stat,
            0x1f80_1074 => self.mask,
            // Reading the master switch turns it off: how a program takes a lock.
            0x1f80_1078 => std::mem::take(&mut self.enabled),
            0x1f80_10f4 => self.dma_interrupt[0],
            0x1f80_1574 => self.dma_interrupt[1],
            0x1f80_1080..=0x1f80_10ef | 0x1f80_1500..=0x1f80_155f => {
                let channel = self.dma[channel(at)];
                [channel.address, channel.blocks, channel.control, channel.tag][(at >> 2 & 3) as usize]
            }
            0x1f80_1100..=0x1f80_112f | 0x1f80_1480..=0x1f80_14af => {
                let counter = &mut self.counters[counter(at)];
                match at & 0xc {
                    0 => counter.count as u32,
                    4 => {
                        // The two marks of a passed target and an overflow go when they are read.
                        let mode = counter.mode;
                        counter.mode &= !0x1800;
                        mode
                    }
                    8 => counter.target,
                    _ => 0,
                }
            }
            0x1f80_1600..=0x1f80_165b => self.usb.read((at >> 2 & 31) as usize),
            0x1f80_8200..=0x1f80_823f => self.sio2.command((at >> 2 & 15) as usize),
            0x1f80_826c => self.sio2.status(),
            0x1f80_8270 => 0xf,
            0x1f90_0000..=0x1f90_07ff => {
                let at = (at & 0x7ff) as usize;
                u32::from(self.spu.read(at)) | u32::from(self.spu.read(at + 2)) << 16
            }
            _ => self.kept.get(&at).copied().unwrap_or(0),
        }
    }

    #[inline]
    pub fn store(&mut self, at: u32, size: u32, value: u32) {
        let bytes = size as usize;
        match at {
            0..=0x007f_ffff => self.write_ram(at, size, value),
            0x1f80_0000..=0x1f80_03ff => put(&mut self.scratchpad, at as usize & 0x3ff, bytes, value),
            0x1f40_2000..=0x1f40_20ff => self.cdvd.write(at, value as u8),
            0x1f80_380c => self.text.push(value as u8),
            0x1f80_8260 => self.sio2.send(value as u8),
            0x1f80_1000..=0x1f80_ffff | 0x1f90_0000..=0x1f90_ffff => {
                let (word, shift) = (at & !3, 8 * (at & 3));
                let mask = if size == 4 { u32::MAX } else { ((1 << (8 * size)) - 1) << shift };
                self.set_register(word, value << shift, mask);
            }
            _ => {}
        }
    }

    /// Writes the bits of `mask` of the register at `at`, a word's address.
    fn set_register(&mut self, at: u32, value: u32, mask: u32) {
        let merge = |old: u32| old & !mask | value & mask;
        match at {
            // A zero takes a line back.
            0x1f80_1070 => self.stat &= value | !mask,
            0x1f80_1074 => self.mask = merge(self.mask),
            0x1f80_1078 => self.enabled = merge(self.enabled),
            0x1f80_10f4 | 0x1f80_1574 => {
                let bank = &mut self.dma_interrupt[usize::from(at == 0x1f80_1574)];
                // A one takes a channel's mark back.
                let marks = *bank & 0x7f00_0000 & !(value & mask);
                *bank = merge(*bank) & 0x00ff_ffff | marks;
            }
            0x1f80_1080..=0x1f80_10ef | 0x1f80_1500..=0x1f80_155f => {
                let n = channel(at);
                let channel = &mut self.dma[n];
                let register = [&mut channel.address, &mut channel.blocks, &mut channel.control, &mut channel.tag];
                let [address, blocks, control, tag] = register;
                match at & 0xc {
                    0 => *address = merge(*address) & 0x00ff_ffff,
                    4 => *blocks = merge(*blocks),
                    8 => {
                        *control = merge(*control);
                        if *control & BUSY != 0 {
                            self.start(n);
                        } else if matches!(n, SPU_0 | SPU_1) {
                            self.spu.stop(usize::from(n == SPU_1));
                        }
                    }
                    _ => *tag = merge(*tag) & 0x00ff_ffff,
                }
            }
            0x1f80_1100..=0x1f80_112f | 0x1f80_1480..=0x1f80_14af => {
                let counter = &mut self.counters[counter(at)];
                match at & 0xc {
                    0 => counter.count = u64::from(merge(counter.count as u32)),
                    4 => {
                        *counter = Counter { count: 0, mode: merge(counter.mode) & 0xe3ff | 0x400, fraction: 0, fired: false, ..*counter };
                    }
                    8 => {
                        counter.target = merge(counter.target);
                        // A counter that starts again by itself takes a new target afresh.
                        if counter.mode & 0x80 == 0 {
                            counter.mode |= 0x400;
                        }
                    }
                    _ => {}
                }
            }
            0x1f80_1450 => {
                if value & mask & 2 != 0 {
                    self.calls = true;
                }
                let old = self.kept.get(&at).copied().unwrap_or(0);
                self.kept.insert(at, merge(old) & !2);
            }
            0x1f80_1600..=0x1f80_165b => self.usb.write((at >> 2 & 31) as usize, value & mask),
            0x1f90_0000..=0x1f90_07ff => {
                for half in 0..2 {
                    if mask >> (16 * half) & 0xffff != 0 {
                        self.spu.write((at & 0x7ff) as usize + 2 * half, (value >> (16 * half)) as u16);
                    }
                }
            }
            0x1f80_8200..=0x1f80_823f => self.sio2.set_command((at >> 2 & 15) as usize, value & mask),
            // The pads' port starts what its queue holds, and has it done at once.
            0x1f80_8268 => {
                // The start may have the reset's bits along, and what was queued is still sent.
                if value & mask & 0xc != 0 && value & mask & 1 == 0 {
                    self.sio2.reset();
                }
                if value & mask & 1 != 0 {
                    self.sio2.run();
                    if std::mem::take(&mut self.sio2.waited_for) {
                        self.take_answers();
                    }
                    self.raise(line::SIO2);
                }
                self.kept.insert(at, value & mask & !1);
            }
            _ => {
                let old = self.kept.get(&at).copied().unwrap_or(0);
                self.kept.insert(at, merge(old));
            }
        }
    }

    pub fn raise(&mut self, lines: u32) {
        self.stat |= lines;
    }

    /// A channel was started. The two of the SIF run with the other side's; the rest move
    /// nothing, and end after the time their words take.
    fn start(&mut self, n: usize) {
        if matches!(n, DISC | SIF0 | SIF1) || self.ending.iter().any(|&(_, ending)| ending == n) {
            return;
        }
        let Channel { blocks, address, .. } = self.dma[n];
        let words = (blocks >> 16).max(1) * (blocks & 0xffff);
        if n == SIO2_IN {
            let bytes: Vec<u8> = (0..4 * words).map(|at| self.ram[(address + at) as usize & (RAM - 1)]).collect();
            self.sio2.send_blocks(&bytes, (blocks & 0xffff) as usize * 4);
        }
        // The answers are there once the queue has run.
        if n == SIO2_OUT {
            self.sio2.waited_for = true;
            return;
        }
        if matches!(n, SPU_0 | SPU_1) {
            return self.move_sound(n, address, words);
        }
        self.end_after(n, words);
    }

    /// The transfer of a channel of the sound processor, to it or from it.
    fn move_sound(&mut self, n: usize, address: u32, words: u32) {
        /// The cycles a word takes.
        const EACH: u32 = 12;
        let core = usize::from(n == SPU_1);
        if self.spu.streams(core) {
            return;
        }
        if self.dma[n].control & 1 == 0 {
            for (at, half) in (0..).step_by(2).zip(self.spu.give(core, 2 * words as usize)) {
                self.write_ram(address + at, 2, u32::from(half));
            }
        } else {
            let halves: Vec<u16> = (0..2 * words).map(|at| get(&self.ram, (address + 2 * at) as usize & (RAM - 1), 2) as u16).collect();
            if !self.spu.take(core, &halves) {
                return;
            }
        }
        self.dma[n].address = address + 4 * words;
        self.end_after(n, words * EACH);
    }

    /// The port's answers to where their channel says.
    fn take_answers(&mut self) {
        let Channel { blocks, address, .. } = self.dma[SIO2_OUT];
        let words = (blocks >> 16).max(1) * (blocks & 0xffff);
        for at in 0..4 * words {
            let byte = self.sio2.receive();
            self.write_ram(address + at, 1, u32::from(byte));
        }
        self.end_after(SIO2_OUT, words);
    }

    /// The `bytes` the drive has ready to where its channel says, once the channel runs.
    fn take_sector(&mut self, bytes: usize) {
        let Channel { blocks, address, control, .. } = self.dma[DISC];
        let block = (blocks & 0xffff).max(1) * 4;
        let room = (blocks >> 16).max(1) * block;
        // What the table of contents has past the channel's end is not asked for.
        if control & BUSY == 0 {
            return;
        }
        let (sector, last) = self.cdvd.take();
        let moved = (room as usize).min(bytes);
        for (at, byte) in sector[..moved].iter().enumerate() {
            self.write_ram(address + at as u32, 1, u32::from(*byte));
        }
        let moved = moved as u32;
        let left = (blocks >> 16).max(1).saturating_sub(moved.div_ceil(block));
        self.dma[DISC].address = address + moved;
        self.dma[DISC].blocks = left << 16 | blocks & 0xffff;
        if left == 0 {
            self.end(DISC);
        }
        if last {
            self.raise(line::CDVD);
        }
    }

    /// Channel `n` ends once `cycles` have passed.
    pub fn end_after(&mut self, n: usize, cycles: u32) {
        self.ending.push((cycles.max(1), n));
    }

    fn end(&mut self, n: usize) {
        self.dma[n].control &= !BUSY;
        let (bank, bit) = if n < 7 { (0, n) } else { (1, n - 7) };
        let register = &mut self.dma_interrupt[bank];
        // The SIF's channels have a flag for their tags no mask turns off.
        if *register & 1 << (16 + bit) != 0 || matches!(n, SIF0 | SIF1) {
            *register |= 1 << (24 + bit);
            if *register & 1 << 23 != 0 {
                *register |= 1 << 31;
            }
            self.raise(line::DMA);
        }
    }

    /// Lets `cycles` of the processor's clock pass.
    pub fn tick(&mut self, cycles: u32) {
        if self.cdvd.tick(cycles) {
            self.raise(line::CDVD);
        }
        if let Some((at, number)) = self.usb.tick(cycles) {
            self.write_ram(at, 4, number);
            if self.usb.line() {
                self.raise(line::USB);
            }
        }
        self.spu.advance(cycles);
        for (core, n) in [SPU_0, SPU_1].into_iter().enumerate() {
            if self.spu.streams(core) {
                let (taken, last) = self.spu.streamed(core);
                self.dma[n].address += 2 * taken;
                if last {
                    self.end(n);
                }
            }
        }
        if self.spu.interrupted() {
            self.raise(line::SPU);
        }
        if let Some(bytes) = self.cdvd.waiting() {
            self.take_sector(bytes);
        }
        let mut at = 0;
        while at < self.ending.len() {
            if self.ending[at].0 <= cycles {
                let (_, n) = self.ending.remove(at);
                if matches!(n, SPU_0 | SPU_1) {
                    self.spu.moved(usize::from(n == SPU_1));
                }
                self.end(n);
            } else {
                self.ending[at].0 -= cycles;
                at += 1;
            }
        }
        for n in 0..6 {
            self.count(n, cycles);
        }
    }

    fn count(&mut self, n: usize, cycles: u32) {
        /// The processor's cycles in a line of the picture, and in a dot of it.
        const LINE: u32 = 2_343;
        let counter = &mut self.counters[n];
        let mode = counter.mode;
        let divisor = match n {
            1 | 3 if mode & 0x100 != 0 => LINE,
            2 if mode & 0x200 != 0 => 8,
            4 | 5 => [1, 8, 16, 256][(mode >> 13 & 3) as usize],
            _ => 1,
        };
        counter.fraction += cycles;
        let ticks = counter.fraction / divisor;
        if ticks == 0 {
            return;
        }
        counter.fraction %= divisor;
        let before = counter.count;
        counter.count += u64::from(ticks);
        let top = if n < 3 { 0x1_0000 } else { 0x1_0000_0000 };
        let target = u64::from(counter.target);
        let mut interrupt = false;
        if before < target && counter.count >= target {
            counter.mode |= 0x800;
            interrupt |= mode & 0x10 != 0;
            if mode & 8 != 0 {
                counter.count -= target;
            }
        }
        if counter.count >= top {
            counter.count -= top;
            counter.mode |= 0x1000;
            interrupt |= mode & 0x20 != 0;
        }
        if interrupt && (mode & 0x40 != 0 || !counter.fired) {
            counter.fired = true;
            // The interrupt's own flag, which turns over or falls and stays.
            if mode & 0x40 == 0 {
                counter.mode &= !0x400;
            } else if mode & 0x80 != 0 {
                counter.mode ^= 0x400;
            }
            self.raise(line::COUNTERS[n]);
        }
    }
}

/// The channel whose registers `at` is among.
fn channel(at: u32) -> usize {
    if at < 0x1f80_1500 { ((at - 0x1f80_1080) >> 4) as usize } else { ((at - 0x1f80_1500) >> 4) as usize + 7 }
}

fn counter(at: u32) -> usize {
    if at < 0x1f80_1480 { ((at - 0x1f80_1100) >> 4) as usize } else { ((at - 0x1f80_1480) >> 4) as usize + 3 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_master_switch_goes_off_when_it_is_read() {
        let mut drivers = Drivers::new();
        drivers.store(0x1f80_1074, 4, 1);
        drivers.store(0x1f80_1078, 4, 1);
        drivers.raise(line::VBLANK_START);
        assert!(drivers.line());
        assert_eq!(drivers.load(0x1f80_1078, 4), 1);
        assert!(!drivers.line());
    }

    #[test]
    fn a_counter_interrupts_at_its_target_and_starts_again() {
        let mut drivers = Drivers::new();
        drivers.store(0x1f80_14a4, 4, 0x58);
        drivers.store(0x1f80_14a8, 4, 100);
        drivers.tick(99);
        assert_eq!(drivers.stat, 0);
        drivers.tick(3);
        assert_eq!((drivers.stat, drivers.load(0x1f80_14a0, 4)), (line::COUNTERS[5], 2));
    }

    #[test]
    fn a_channel_ends_with_its_interrupt() {
        let mut drivers = Drivers::new();
        drivers.store(0x1f80_1574, 4, 1 << 23 | 1 << 16);
        drivers.store(0x1f80_1504, 4, 0x0001_0010);
        drivers.store(0x1f80_1508, 4, 0x0100_0201);
        assert_ne!(drivers.load(0x1f80_1508, 4) & BUSY, 0);
        drivers.tick(16 * 12);
        assert_eq!((drivers.load(0x1f80_1508, 4) & BUSY, drivers.stat), (0, line::DMA));
    }
}
