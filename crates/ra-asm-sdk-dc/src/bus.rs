//! The bus the access layer writes through. [`Mmio`] is the console's own: a volatile read or
//! write at the register's address. [`FakeBus`] is a test's: a small memory that answers reads
//! and keeps every access in order, so a test can say exactly which registers a function wrote.
//!
//! An address is a physical one, or a `P4` one for the SH-4's own registers, as everywhere in
//! this crate.

use crate::map;
use crate::sh4::ccn;

/// Reads and writes of 8, 16 and 32 bits at an address, and the 32-byte burst of a store queue.
pub trait Bus {
    /// Reads a byte.
    fn read8(&mut self, address: u32) -> u8;
    /// Reads 16 bits.
    fn read16(&mut self, address: u32) -> u16;
    /// Reads 32 bits.
    fn read32(&mut self, address: u32) -> u32;
    /// Writes a byte.
    fn write8(&mut self, address: u32, value: u8);
    /// Writes 16 bits.
    fn write16(&mut self, address: u32, value: u16);
    /// Writes 32 bits.
    fn write32(&mut self, address: u32, value: u32);
    /// Sends eight words at once to the 32 bytes at `address`, as a store queue does: the way
    /// into the tile accelerator.
    fn burst(&mut self, address: u32, words: &[u32; 8]);
}

/// The console's bus. A physical address is reached through `P2`; a `P4` address as it is.
#[derive(Debug, Clone, Copy)]
pub struct Mmio {
    prefetch: fn(u32),
}

impl Mmio {
    /// The bus of the console this program runs on. `prefetch` runs the SH-4's `pref`
    /// instruction on the address it is given, which sends a store queue out; it is the one
    /// instruction the bus needs that Rust cannot write, so the program's startup code brings it.
    ///
    /// # Safety
    ///
    /// The program must run on the console, in privileged mode, where the addresses of this
    /// crate are the registers it says they are.
    pub const unsafe fn new(prefetch: fn(u32)) -> Self {
        Self { prefetch }
    }

    /// The address the processor uses for a bus address.
    const fn address(address: u32) -> usize {
        if address < map::P1 { map::p2(address) as usize } else { address as usize }
    }
}

impl Bus for Mmio {
    fn read8(&mut self, address: u32) -> u8 {
        // SAFETY: `new`'s caller said the address is a register of the console.
        unsafe { core::ptr::read_volatile(Self::address(address) as *const u8) }
    }

    fn read16(&mut self, address: u32) -> u16 {
        // SAFETY: `new`'s caller said the address is a register of the console.
        unsafe { core::ptr::read_volatile(Self::address(address) as *const u16) }
    }

    fn read32(&mut self, address: u32) -> u32 {
        // SAFETY: `new`'s caller said the address is a register of the console.
        unsafe { core::ptr::read_volatile(Self::address(address) as *const u32) }
    }

    fn write8(&mut self, address: u32, value: u8) {
        // SAFETY: `new`'s caller said the address is a register of the console.
        unsafe { core::ptr::write_volatile(Self::address(address) as *mut u8, value) }
    }

    fn write16(&mut self, address: u32, value: u16) {
        // SAFETY: `new`'s caller said the address is a register of the console.
        unsafe { core::ptr::write_volatile(Self::address(address) as *mut u16, value) }
    }

    fn write32(&mut self, address: u32, value: u32) {
        // SAFETY: `new`'s caller said the address is a register of the console.
        unsafe { core::ptr::write_volatile(Self::address(address) as *mut u32, value) }
    }

    fn burst(&mut self, address: u32, words: &[u32; 8]) {
        // Both queues are pointed at the 64 MiB the address is in, the words fill the queue the
        // address picks, and the prefetch sends it.
        let area = ccn::queue_area(address);
        self.write32(ccn::QACR0, area);
        self.write32(ccn::QACR1, area);
        let queue = map::store_queue(address);
        for (i, word) in words.iter().enumerate() {
            self.write32(queue + 4 * i as u32, *word);
        }
        (self.prefetch)(queue);
    }
}

/// What an access was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A read, and the value it got.
    Read,
    /// A write.
    Write,
    /// One of the eight words of a burst, in their order, at the burst's address.
    Burst,
}

/// One access a [`FakeBus`] saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    /// A read, a write, or a word of a burst.
    pub kind: Kind,
    /// The width: 8, 16 or 32.
    pub bits: u8,
    /// The address.
    pub address: u32,
    /// The value read or written.
    pub value: u32,
}

impl Access {
    /// A write of a byte.
    pub const fn write8(address: u32, value: u8) -> Self {
        Self { kind: Kind::Write, bits: 8, address, value: value as u32 }
    }

    /// A write of 16 bits.
    pub const fn write16(address: u32, value: u16) -> Self {
        Self { kind: Kind::Write, bits: 16, address, value: value as u32 }
    }

    /// A write of 32 bits.
    pub const fn write32(address: u32, value: u32) -> Self {
        Self { kind: Kind::Write, bits: 32, address, value }
    }

    /// A word of a burst.
    pub const fn burst(address: u32, value: u32) -> Self {
        Self { kind: Kind::Burst, bits: 32, address, value }
    }
}

/// A word of a fake bus's memory.
#[derive(Debug, Clone, Copy)]
struct Cell {
    address: u32,
    value: u32,
    /// A write does not change it: a status register a test sets.
    pinned: bool,
}

/// The words a [`FakeBus`] can hold.
const CELLS: usize = 256;
/// The accesses a [`FakeBus`] can keep.
const LOG: usize = 1024;

/// A bus for tests: a memory of 32-bit words, empty words reading zero, and a log of every
/// access. It holds no more than a test needs and panics when it is full.
#[derive(Debug, Clone)]
pub struct FakeBus {
    cells: [Cell; CELLS],
    used: usize,
    log: [Access; LOG],
    len: usize,
}

impl Default for FakeBus {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeBus {
    /// An empty bus.
    pub const fn new() -> Self {
        Self {
            cells: [Cell { address: 0, value: 0, pinned: false }; CELLS],
            used: 0,
            log: [Access { kind: Kind::Read, bits: 0, address: 0, value: 0 }; LOG],
            len: 0,
        }
    }

    fn cell(&mut self, address: u32) -> &mut Cell {
        let address = address & !3;
        if let Some(at) = self.cells[..self.used].iter().position(|cell| cell.address == address) {
            return &mut self.cells[at];
        }
        assert!(self.used < CELLS, "the fake bus holds no more words");
        self.cells[self.used] = Cell { address, value: 0, pinned: false };
        self.used += 1;
        &mut self.cells[self.used - 1]
    }

    /// Sets the word at `address` without a trace in the log.
    pub fn set(&mut self, address: u32, value: u32) {
        let cell = self.cell(address);
        (cell.value, cell.pinned) = (value, false);
    }

    /// Sets the word at `address` and keeps it there whatever is written: a status register.
    pub fn pin(&mut self, address: u32, value: u32) {
        let cell = self.cell(address);
        (cell.value, cell.pinned) = (value, true);
    }

    /// The word at `address` now, without a trace in the log.
    pub fn get(&mut self, address: u32) -> u32 {
        self.cell(address).value
    }

    /// Every access so far, in order.
    pub fn log(&self) -> &[Access] {
        &self.log[..self.len]
    }

    /// The writes and bursts so far, in order.
    pub fn writes(&self) -> impl Iterator<Item = Access> + '_ {
        self.log().iter().copied().filter(|access| access.kind != Kind::Read)
    }

    /// Forgets the accesses so far; the memory stays.
    pub fn clear_log(&mut self) {
        self.len = 0;
    }

    fn record(&mut self, kind: Kind, bits: u8, address: u32, value: u32) {
        assert!(self.len < LOG, "the fake bus keeps no more accesses");
        self.log[self.len] = Access { kind, bits, address, value };
        self.len += 1;
    }

    /// The mask of an access's bits and the place of its lowest in the word it is in.
    const fn lane(address: u32, bits: u8) -> (u32, u32) {
        (if bits == 32 { u32::MAX } else { (1 << bits) - 1 }, 8 * (address & 3))
    }

    fn read(&mut self, address: u32, bits: u8) -> u32 {
        let (mask, shift) = Self::lane(address, bits);
        let value = (self.cell(address).value >> shift) & mask;
        self.record(Kind::Read, bits, address, value);
        value
    }

    fn write(&mut self, address: u32, bits: u8, value: u32) {
        let (mask, shift) = Self::lane(address, bits);
        let cell = self.cell(address);
        if !cell.pinned {
            cell.value = (cell.value & !(mask << shift)) | ((value & mask) << shift);
        }
        self.record(Kind::Write, bits, address, value & mask);
    }
}

impl Bus for FakeBus {
    fn read8(&mut self, address: u32) -> u8 {
        self.read(address, 8) as u8
    }

    fn read16(&mut self, address: u32) -> u16 {
        self.read(address, 16) as u16
    }

    fn read32(&mut self, address: u32) -> u32 {
        self.read(address, 32)
    }

    fn write8(&mut self, address: u32, value: u8) {
        self.write(address, 8, u32::from(value));
    }

    fn write16(&mut self, address: u32, value: u16) {
        self.write(address, 16, u32::from(value));
    }

    fn write32(&mut self, address: u32, value: u32) {
        self.write(address, 32, value);
    }

    fn burst(&mut self, address: u32, words: &[u32; 8]) {
        for word in words {
            self.record(Kind::Burst, 32, address, *word);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;

    #[test]
    fn a_fake_bus_keeps_what_is_written_and_every_access() {
        let mut bus = FakeBus::new();
        assert_eq!(bus.read32(0x005f_8044), 0, "an empty word reads zero");
        bus.write32(0x005f_8044, 0x1234_5678);
        bus.write8(0x005f_8045, 0xab);
        assert_eq!(bus.read16(0x005f_8044), 0xab78, "a narrow write changes its own bytes");
        assert_eq!(bus.read8(0x005f_8047), 0x12);
        assert_eq!(bus.writes().collect::<Vec<_>>(), [Access::write32(0x005f_8044, 0x1234_5678), Access::write8(0x005f_8045, 0xab)]);
        assert_eq!(bus.log().len(), 5);
        bus.clear_log();
        assert_eq!((bus.log().len(), bus.get(0x005f_8044)), (0, 0x1234_ab78));
    }

    #[test]
    fn a_pinned_word_stands_and_a_burst_is_eight_words() {
        let mut bus = FakeBus::new();
        bus.pin(0xffe8_0010, 0x60);
        bus.write16(0xffe8_0010, 0);
        assert_eq!(bus.read16(0xffe8_0010), 0x60);
        bus.clear_log();
        bus.burst(0x1000_0000, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let words: Vec<u32> = bus.writes().map(|access| access.value).collect();
        assert_eq!(words, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(bus.writes().all(|access| access == Access::burst(0x1000_0000, access.value)));
    }
}
