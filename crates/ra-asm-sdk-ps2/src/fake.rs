//! A bus for tests: a small memory that records every access. It keeps everything in fixed
//! arrays, so it needs no allocator and the layers above this crate can test with it too.
//!
//! The memory is kept a quadword at a time, so an access of any width finds what an access of
//! another width left. A test can set memory before a run, queue the values the next reads of a
//! register give (a channel that is busy twice and then free), and give the fake a hook that
//! plays a device: it is called after each write and may change the memory, as a device does
//! when it is started.

use crate::bus::Bus;

/// How many different quadwords a fake holds.
pub const CELLS: usize = 512;
/// How many accesses a fake records.
pub const LOG: usize = 256;
/// How many queued reads a fake holds at a time.
pub const REPLIES: usize = 64;

/// One access of the bus: the address, the bits of its width, and the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// A read, and what it gave.
    Read(u32, u8, u128),
    /// A write.
    Write(u32, u8, u128),
}

/// What a fake calls after each write: the fake, the address and the value.
pub type Hook = fn(&mut Fake, u32, u128);

/// The fake bus.
#[derive(Debug, Clone)]
pub struct Fake {
    cells: [(u32, [u8; 16]); CELLS],
    used: usize,
    log: [Access; LOG],
    logged: usize,
    replies: [(u32, u128); REPLIES],
    queued: usize,
    hook: Option<Hook>,
}

impl Default for Fake {
    fn default() -> Self {
        Self::new()
    }
}

impl Fake {
    /// A fake with all of memory zero.
    pub const fn new() -> Self {
        Self {
            cells: [(0, [0; 16]); CELLS],
            used: 0,
            log: [Access::Read(0, 0, 0); LOG],
            logged: 0,
            replies: [(0, 0); REPLIES],
            queued: 0,
            hook: None,
        }
    }

    fn byte(&self, address: u32) -> u8 {
        let cell = address & !15;
        self.cells[..self.used].iter().find(|(at, _)| *at == cell).map_or(0, |(_, bytes)| bytes[(address & 15) as usize])
    }

    fn set_byte(&mut self, address: u32, value: u8) {
        let cell = address & !15;
        let index = if let Some(index) = self.cells[..self.used].iter().position(|(at, _)| *at == cell) {
            index
        } else {
            assert!(self.used < CELLS, "the fake bus holds {CELLS} quadwords");
            self.cells[self.used] = (cell, [0; 16]);
            self.used += 1;
            self.used - 1
        };
        self.cells[index].1[(address & 15) as usize] = value;
    }

    /// The `bits` at `address`, without a record.
    pub fn get(&self, address: u32, bits: u8) -> u128 {
        (0..u32::from(bits / 8)).rev().fold(0, |value, n| value << 8 | u128::from(self.byte(address + n)))
    }

    /// Puts the low `bits` of `value` at `address`, without a record.
    ///
    /// # Panics
    ///
    /// When more than [`CELLS`] different quadwords are set.
    pub fn set(&mut self, address: u32, bits: u8, value: u128) {
        for n in 0..u32::from(bits / 8) {
            self.set_byte(address + n, (value >> (8 * n)) as u8);
        }
    }

    /// Puts `bytes` at `address` on, without a record.
    pub fn load(&mut self, address: u32, bytes: &[u8]) {
        for (at, byte) in (address..).zip(bytes) {
            self.set_byte(at, *byte);
        }
    }

    /// The bytes from `address` on, without a record.
    pub fn bytes(&self, address: u32, bytes: &mut [u8]) {
        for (at, byte) in (address..).zip(bytes) {
            *byte = self.byte(at);
        }
    }

    /// Makes the next read of `address` that has no earlier queued value give `value`, cut to the
    /// read's width. Once the queue for an address is empty a read gives what is in memory again.
    ///
    /// # Panics
    ///
    /// When more than [`REPLIES`] values are queued.
    pub fn reply(&mut self, address: u32, value: u128) {
        assert!(self.queued < REPLIES, "the fake bus queues {REPLIES} reads");
        self.replies[self.queued] = (address, value);
        self.queued += 1;
    }

    /// Sets the hook that plays a device.
    pub fn on_write(&mut self, hook: Hook) {
        self.hook = Some(hook);
    }

    /// Every access so far, in order.
    pub fn log(&self) -> &[Access] {
        &self.log[..self.logged]
    }

    /// Forgets the accesses so far.
    pub fn clear_log(&mut self) {
        self.logged = 0;
    }

    /// The writes so far, in order, as address, width and value.
    pub fn writes(&self) -> impl Iterator<Item = (u32, u8, u128)> + '_ {
        self.log().iter().filter_map(|access| match *access {
            Access::Write(address, bits, value) => Some((address, bits, value)),
            Access::Read(..) => None,
        })
    }

    /// Whether the writes so far are exactly `expected`, in order.
    pub fn wrote(&self, expected: &[(u32, u8, u128)]) -> bool {
        self.writes().eq(expected.iter().copied())
    }

    /// How many times `address` was read.
    pub fn reads(&self, address: u32) -> usize {
        self.log().iter().filter(|access| matches!(access, Access::Read(at, ..) if *at == address)).count()
    }

    fn record(&mut self, access: Access) {
        assert!(self.logged < LOG, "the fake bus records {LOG} accesses");
        self.log[self.logged] = access;
        self.logged += 1;
    }

    fn read(&mut self, physical: u32, bits: u8) -> u128 {
        let value = if let Some(index) = self.replies[..self.queued].iter().position(|(at, _)| *at == physical) {
            let value = self.replies[index].1;
            self.replies.copy_within(index + 1..self.queued, index);
            self.queued -= 1;
            if bits == 128 { value } else { value & ((1 << bits) - 1) }
        } else {
            self.get(physical, bits)
        };
        self.record(Access::Read(physical, bits, value));
        value
    }

    fn write(&mut self, physical: u32, bits: u8, value: u128) {
        self.set(physical, bits, value);
        self.record(Access::Write(physical, bits, value));
        if let Some(hook) = self.hook {
            hook(self, physical, value);
        }
    }
}

macro_rules! widths {
    ($($read:ident, $write:ident, $ty:ty, $bits:literal;)*) => {
        impl Bus for Fake {
            $(
                fn $read(&mut self, physical: u32) -> $ty {
                    self.read(physical, $bits) as $ty
                }

                fn $write(&mut self, physical: u32, value: $ty) {
                    self.write(physical, $bits, u128::from(value));
                }
            )*
        }
    };
}

widths! {
    read8, write8, u8, 8;
    read16, write16, u16, 16;
    read32, write32, u32, 32;
    read64, write64, u64, 64;
    read128, write128, u128, 128;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fake_keeps_memory_and_records_accesses_in_order() {
        let mut bus = Fake::new();
        bus.write32(0x10, 7);
        assert_eq!(bus.read32(0x10), 7);
        assert_eq!(bus.read64(0x18), 0);
        assert_eq!(bus.log(), [Access::Write(0x10, 32, 7), Access::Read(0x10, 32, 7), Access::Read(0x18, 64, 0)]);
        assert!(bus.wrote(&[(0x10, 32, 7)]));
        bus.clear_log();
        assert!(bus.wrote(&[]));
    }

    #[test]
    fn every_width_reads_what_another_wrote() {
        let mut bus = Fake::new();
        bus.write128(0x40, 0x0f0e_0d0c_0b0a_0908_0706_0504_0302_0100);
        assert_eq!(bus.read8(0x41), 0x01);
        assert_eq!(bus.read16(0x42), 0x0302);
        assert_eq!(bus.read32(0x44), 0x0706_0504);
        assert_eq!(bus.read64(0x48), 0x0f0e_0d0c_0b0a_0908);
        bus.write8(0x4f, 0xff);
        bus.write16(0x40, 0xaaaa);
        assert_eq!(bus.read128(0x40), 0xff0e_0d0c_0b0a_0908_0706_0504_0302_aaaa);
        // A read across two quadwords.
        bus.write64(0x5c, 0x1122_3344_5566_7788);
        assert_eq!((bus.read32(0x5c), bus.read32(0x60)), (0x5566_7788, 0x1122_3344));
    }

    #[test]
    fn queued_reads_come_first_and_in_order_for_their_address() {
        let mut bus = Fake::new();
        bus.set(0x20, 32, 9);
        bus.reply(0x20, 1);
        bus.reply(0x28, 5);
        bus.reply(0x20, 0x1_0000_0002);
        assert_eq!([bus.read32(0x20), bus.read32(0x20), bus.read32(0x20)], [1, 2, 9]);
        assert_eq!([bus.read64(0x28), bus.read64(0x28)], [5, 0]);
    }

    #[test]
    fn the_hook_sees_each_write_and_may_change_memory() {
        let mut bus = Fake::new();
        bus.on_write(|bus, address, value| {
            if address == 0x30 {
                bus.set(0x34, 32, value + 1);
            }
        });
        bus.write32(0x30, 41);
        assert_eq!(bus.get(0x34, 32), 42);
        assert!(bus.wrote(&[(0x30, 32, 41)]), "what the hook sets is not a write of the program's");
    }

    #[test]
    fn bytes_load_and_read_back() {
        let mut bus = Fake::new();
        bus.load(0x4e, &[0xde, 0xad, 0xbe, 0xef, 0x01]);
        assert_eq!((bus.get(0x4e, 16), bus.get(0x50, 32)), (0xadde, 0x0001_efbe));
        let mut back = [0; 5];
        bus.bytes(0x4e, &mut back);
        assert_eq!(back, [0xde, 0xad, 0xbe, 0xef, 0x01]);
    }
}
