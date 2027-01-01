//! A bus for tests: a small memory of words that records every access. It keeps everything in
//! fixed arrays, so it needs no allocator and the layers above this crate can test with it too.
//!
//! A test can set words before a run, queue the values the next reads of a register give (a
//! status that is busy twice and then free), and give the fake a hook that plays a device: it is
//! called after each write and may change the memory, as a device does when it is started.

use crate::bus::Bus;

/// How many different words a fake holds.
pub const WORDS: usize = 512;
/// How many accesses a fake records.
pub const LOG: usize = 1024;
/// How many queued reads a fake holds at a time.
pub const REPLIES: usize = 64;

/// One access of the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// A read of an address, and what it gave.
    Read(u32, u32),
    /// A write of a value to an address.
    Write(u32, u32),
}

/// What a fake calls after each write: the fake, the address and the value.
pub type Hook = fn(&mut Fake, u32, u32);

/// The fake bus.
#[derive(Debug, Clone)]
pub struct Fake {
    words: [(u32, u32); WORDS],
    used: usize,
    log: [Access; LOG],
    logged: usize,
    replies: [(u32, u32); REPLIES],
    queued: usize,
    hook: Option<Hook>,
}

impl Default for Fake {
    fn default() -> Self {
        Self::new()
    }
}

impl Fake {
    /// A fake with every word zero.
    pub const fn new() -> Self {
        Self {
            words: [(0, 0); WORDS],
            used: 0,
            log: [Access::Read(0, 0); LOG],
            logged: 0,
            replies: [(0, 0); REPLIES],
            queued: 0,
            hook: None,
        }
    }

    /// The word at `address`, without a record.
    pub fn get(&self, address: u32) -> u32 {
        self.words[..self.used].iter().find(|(at, _)| *at == address).map_or(0, |&(_, value)| value)
    }

    /// Puts `value` at `address`, without a record.
    ///
    /// # Panics
    ///
    /// When more than [`WORDS`] different addresses are set.
    pub fn set(&mut self, address: u32, value: u32) {
        if let Some(word) = self.words[..self.used].iter_mut().find(|(at, _)| *at == address) {
            word.1 = value;
            return;
        }
        assert!(self.used < WORDS, "the fake bus holds {WORDS} words");
        self.words[self.used] = (address, value);
        self.used += 1;
    }

    /// Puts `bytes` at `address` on as big-endian words, without a record.
    pub fn load(&mut self, address: u32, bytes: &[u8]) {
        let mut at = address;
        for chunk in bytes.chunks(4) {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            self.set(at, u32::from_be_bytes(word));
            at += 4;
        }
    }

    /// The bytes from `address` on, without a record.
    pub fn bytes(&self, address: u32, bytes: &mut [u8]) {
        let mut at = address;
        for chunk in bytes.chunks_mut(4) {
            chunk.copy_from_slice(&self.get(at).to_be_bytes()[..chunk.len()]);
            at += 4;
        }
    }

    /// Makes the next read of `address` that has no earlier queued value give `value`. Once the
    /// queue for an address is empty a read gives the word in memory again.
    ///
    /// # Panics
    ///
    /// When more than [`REPLIES`] values are queued.
    pub fn reply(&mut self, address: u32, value: u32) {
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

    /// The writes so far, in order, as address and value.
    pub fn writes(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.log().iter().filter_map(|access| match *access {
            Access::Write(address, value) => Some((address, value)),
            Access::Read(..) => None,
        })
    }

    /// Whether the writes so far are exactly `expected`, in order.
    pub fn wrote(&self, expected: &[(u32, u32)]) -> bool {
        self.writes().eq(expected.iter().copied())
    }

    /// How many times `address` was read.
    pub fn reads(&self, address: u32) -> usize {
        self.log().iter().filter(|access| matches!(access, Access::Read(at, _) if *at == address)).count()
    }

    fn record(&mut self, access: Access) {
        assert!(self.logged < LOG, "the fake bus records {LOG} accesses");
        self.log[self.logged] = access;
        self.logged += 1;
    }
}

impl Bus for Fake {
    fn read(&mut self, physical: u32) -> u32 {
        let value = if let Some(index) = self.replies[..self.queued].iter().position(|(at, _)| *at == physical) {
            let value = self.replies[index].1;
            self.replies.copy_within(index + 1..self.queued, index);
            self.queued -= 1;
            value
        } else {
            self.get(physical)
        };
        self.record(Access::Read(physical, value));
        value
    }

    fn write(&mut self, physical: u32, value: u32) {
        self.set(physical, value);
        self.record(Access::Write(physical, value));
        if let Some(hook) = self.hook {
            hook(self, physical, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fake_keeps_words_and_records_accesses_in_order() {
        let mut bus = Fake::new();
        bus.write(0x10, 7);
        assert_eq!(bus.read(0x10), 7);
        assert_eq!(bus.read(0x14), 0);
        assert_eq!(bus.log(), [Access::Write(0x10, 7), Access::Read(0x10, 7), Access::Read(0x14, 0)]);
        assert!(bus.wrote(&[(0x10, 7)]));
        bus.clear_log();
        assert!(bus.wrote(&[]));
    }

    #[test]
    fn queued_reads_come_first_and_in_order_for_their_address() {
        let mut bus = Fake::new();
        bus.set(0x20, 9);
        bus.reply(0x20, 1);
        bus.reply(0x24, 5);
        bus.reply(0x20, 2);
        assert_eq!([bus.read(0x20), bus.read(0x20), bus.read(0x20)], [1, 2, 9]);
        assert_eq!([bus.read(0x24), bus.read(0x24)], [5, 0]);
    }

    #[test]
    fn the_hook_sees_each_write_and_may_change_memory() {
        let mut bus = Fake::new();
        bus.on_write(|bus, address, value| {
            if address == 0x30 {
                bus.set(0x34, value + 1);
            }
        });
        bus.write(0x30, 41);
        assert_eq!(bus.get(0x34), 42);
        assert!(bus.wrote(&[(0x30, 41)]), "what the hook sets is not a write of the program's");
    }

    #[test]
    fn bytes_load_and_read_back() {
        let mut bus = Fake::new();
        bus.load(0x40, &[0xde, 0xad, 0xbe, 0xef, 0x01]);
        assert_eq!((bus.get(0x40), bus.get(0x44)), (0xdead_beef, 0x0100_0000));
        let mut back = [0; 5];
        bus.bytes(0x40, &mut back);
        assert_eq!(back, [0xde, 0xad, 0xbe, 0xef, 0x01]);
    }
}
