//! A bus for tests: a big-endian memory of bytes, empty ones reading zero, that records every
//! access, with the processor's special registers and a time base beside it. It needs the
//! standard library, so it is here only in this crate's tests and with the `fake` feature.
//!
//! A test can set memory before a run, queue the values the next reads of a register give (a
//! status that is busy twice and then free), and give the fake a hook that plays a device: it is
//! called after each write and may change the memory, as a device does when it is started.

use std::collections::{HashMap, VecDeque};
use std::vec::Vec;

use crate::bus::Bus;

/// One access of the bus's memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    /// A write; clear, a read.
    pub write: bool,
    /// The width: 8, 16 or 32.
    pub bits: u8,
    /// The address.
    pub address: u32,
    /// The value read or written.
    pub value: u32,
}

/// A write of a byte.
pub const fn w8(address: u32, value: u8) -> Access {
    Access { write: true, bits: 8, address, value: value as u32 }
}

/// A write of 16 bits.
pub const fn w16(address: u32, value: u16) -> Access {
    Access { write: true, bits: 16, address, value: value as u32 }
}

/// A write of 32 bits.
pub const fn w32(address: u32, value: u32) -> Access {
    Access { write: true, bits: 32, address, value }
}

/// What a fake calls after each write: the fake and the write.
pub type Hook = fn(&mut Fake, Access);

/// The fake bus.
#[derive(Debug, Clone, Default)]
pub struct Fake {
    bytes: HashMap<u32, u8>,
    replies: HashMap<u32, VecDeque<u32>>,
    log: Vec<Access>,
    hook: Option<Hook>,
    sprs: HashMap<u32, u32>,
    /// The time base. A test sets it; nothing moves it.
    pub time: u64,
}

impl Fake {
    /// A fake with every byte and register zero.
    pub fn new() -> Self {
        Self::default()
    }

    /// The byte at `address`, without a record.
    pub fn get8(&self, address: u32) -> u8 {
        self.bytes.get(&address).copied().unwrap_or(0)
    }

    /// The 16 bits at `address`, without a record.
    pub fn get16(&self, address: u32) -> u16 {
        u16::from(self.get8(address)) << 8 | u16::from(self.get8(address.wrapping_add(1)))
    }

    /// The 32 bits at `address`, without a record.
    pub fn get32(&self, address: u32) -> u32 {
        u32::from(self.get16(address)) << 16 | u32::from(self.get16(address.wrapping_add(2)))
    }

    /// Puts a byte at `address`, without a record.
    pub fn set8(&mut self, address: u32, value: u8) {
        self.bytes.insert(address, value);
    }

    /// Puts 16 bits at `address`, without a record.
    pub fn set16(&mut self, address: u32, value: u16) {
        self.load(address, &value.to_be_bytes());
    }

    /// Puts 32 bits at `address`, without a record.
    pub fn set32(&mut self, address: u32, value: u32) {
        self.load(address, &value.to_be_bytes());
    }

    /// Puts `bytes` at `address` on, without a record.
    pub fn load(&mut self, address: u32, bytes: &[u8]) {
        for (i, byte) in bytes.iter().enumerate() {
            self.set8(address.wrapping_add(i as u32), *byte);
        }
    }

    /// Makes the next read at `address` that has no earlier queued value give `value`, whatever
    /// its width. Once the queue for an address is empty a read gives the memory again.
    pub fn reply(&mut self, address: u32, value: u32) {
        self.replies.entry(address).or_default().push_back(value);
    }

    /// Sets the hook that plays a device.
    pub fn on_write(&mut self, hook: Hook) {
        self.hook = Some(hook);
    }

    /// Every access so far, in order.
    pub fn log(&self) -> &[Access] {
        &self.log
    }

    /// Forgets the accesses so far; the memory stays.
    pub fn clear_log(&mut self) {
        self.log.clear();
    }

    /// The writes so far, in order.
    pub fn writes(&self) -> Vec<Access> {
        self.log.iter().copied().filter(|access| access.write).collect()
    }

    /// Whether the writes so far are exactly `expected`, in order.
    pub fn wrote(&self, expected: &[Access]) -> bool {
        self.writes() == expected
    }

    /// How many times `address` was read.
    pub fn reads(&self, address: u32) -> usize {
        self.log.iter().filter(|access| !access.write && access.address == address).count()
    }

    fn read(&mut self, address: u32, bits: u8) -> u32 {
        let value = match self.replies.get_mut(&address).and_then(VecDeque::pop_front) {
            Some(value) => value & (u32::MAX >> (32 - bits)),
            None => match bits {
                8 => u32::from(self.get8(address)),
                16 => u32::from(self.get16(address)),
                _ => self.get32(address),
            },
        };
        self.log.push(Access { write: false, bits, address, value });
        value
    }

    fn write(&mut self, access: Access) {
        let bytes = access.value.to_be_bytes();
        self.load(access.address, &bytes[4 - usize::from(access.bits / 8)..]);
        self.log.push(access);
        if let Some(hook) = self.hook {
            hook(self, access);
        }
    }
}

impl Bus for Fake {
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
        self.write(w8(address, value));
    }

    fn write16(&mut self, address: u32, value: u16) {
        self.write(w16(address, value));
    }

    fn write32(&mut self, address: u32, value: u32) {
        self.write(w32(address, value));
    }

    fn spr(&mut self, number: u32) -> u32 {
        self.sprs.get(&number).copied().unwrap_or(0)
    }

    fn set_spr(&mut self, number: u32, value: u32) {
        self.sprs.insert(number, value);
    }

    fn time_base(&mut self) -> u64 {
        self.time
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fake_keeps_bytes_big_endian_and_records_accesses_in_order() {
        let mut bus = Fake::new();
        bus.write32(0x10, 0x1234_5678);
        bus.write8(0x11, 0xab);
        assert_eq!(bus.read16(0x10), 0x12ab);
        assert_eq!(bus.read8(0x13), 0x78);
        assert_eq!(bus.read32(0x20), 0, "an empty word reads zero");
        assert!(bus.wrote(&[w32(0x10, 0x1234_5678), w8(0x11, 0xab)]));
        assert_eq!(bus.log().len(), 5);
        bus.clear_log();
        assert!(bus.wrote(&[]));
        assert_eq!(bus.get32(0x10), 0x12ab_5678);
    }

    #[test]
    fn queued_reads_come_first_and_in_order_for_their_address() {
        let mut bus = Fake::new();
        bus.set16(0x20, 9);
        bus.reply(0x20, 1);
        bus.reply(0x24, 5);
        bus.reply(0x20, 2);
        assert_eq!([bus.read16(0x20), bus.read16(0x20), bus.read16(0x20)], [1, 2, 9]);
        assert_eq!([bus.read8(0x24), bus.read8(0x24)], [5, 0]);
        assert_eq!(bus.reads(0x20), 3);
    }

    #[test]
    fn the_hook_sees_each_write_and_may_change_memory() {
        let mut bus = Fake::new();
        bus.on_write(|bus, access| {
            if access.address == 0x30 {
                bus.set8(0x34, access.value as u8 + 1);
            }
        });
        bus.write16(0x30, 41);
        assert_eq!(bus.get8(0x34), 42);
        assert!(bus.wrote(&[w16(0x30, 41)]), "what the hook sets is not a write of the program's");
    }

    #[test]
    fn the_special_registers_and_the_time_base_are_beside_the_memory() {
        let mut bus = Fake::new();
        assert_eq!(bus.spr(1008), 0);
        bus.set_spr(1008, 0xc000);
        bus.time = 77;
        assert_eq!((bus.spr(1008), bus.time_base()), (0xc000, 77));
        assert_eq!(bus.log().len(), 0);
    }
}
