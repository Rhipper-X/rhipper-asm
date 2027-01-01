//! A bus for tests: a small memory that records every access. It keeps everything in fixed
//! arrays, so it needs no allocator and the layers above this crate can test with it too.
//!
//! The memory is a cell for each address that was touched, whatever the width of the access: a
//! register is read and written at one address and one width, and no access here spans two
//! cells. A test can set cells before a run, queue the values the next reads of a register give
//! (a status that is busy twice and then free), and give the fake a hook that plays a device:
//! it is called after each write and may change the memory or queue reads.

use crate::bus::Bus;

/// How many different addresses a fake holds.
pub const CELLS: usize = 1024;
/// How many accesses a fake records.
pub const LOG: usize = 1024;
/// How many queued reads a fake holds at a time.
pub const REPLIES: usize = 256;

/// One access of the bus: the address, the width in bits and the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// A read, and what it gave.
    Read(u32, u8, u32),
    /// A write.
    Write(u32, u8, u32),
}

/// What a fake calls after each write: the fake, the address and the value.
pub type Hook = fn(&mut Fake, u32, u32);

/// The fake bus.
#[derive(Debug, Clone)]
pub struct Fake {
    cells: [(u32, u32); CELLS],
    used: usize,
    log: [Access; LOG],
    logged: usize,
    recording: bool,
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
    /// A fake with every cell zero.
    pub const fn new() -> Self {
        Self {
            cells: [(0, 0); CELLS],
            used: 0,
            log: [Access::Read(0, 0, 0); LOG],
            logged: 0,
            recording: true,
            replies: [(0, 0); REPLIES],
            queued: 0,
            hook: None,
        }
    }

    /// The cell at `address`, without a record.
    pub fn get(&self, address: u32) -> u32 {
        self.cells[..self.used].iter().find(|(at, _)| *at == address).map_or(0, |&(_, value)| value)
    }

    /// Puts `value` at `address`, without a record.
    ///
    /// # Panics
    ///
    /// When more than [`CELLS`] different addresses are set.
    pub fn set(&mut self, address: u32, value: u32) {
        if let Some(cell) = self.cells[..self.used].iter_mut().find(|(at, _)| *at == address) {
            cell.1 = value;
            return;
        }
        assert!(self.used < CELLS, "the fake bus holds {CELLS} cells");
        self.cells[self.used] = (address, value);
        self.used += 1;
    }

    /// Makes the next read of `address` that has no earlier queued value give `value`. Once the
    /// queue for an address is empty a read gives the cell again.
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

    /// Whether accesses are recorded from here on: a test turns it off over a long transfer.
    pub fn record(&mut self, on: bool) {
        self.recording = on;
    }

    /// Every access recorded so far, in order.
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
            Access::Write(address, _, value) => Some((address, value)),
            Access::Read(..) => None,
        })
    }

    /// The values written to `address` so far, in order.
    pub fn written(&self, address: u32) -> impl Iterator<Item = u32> + '_ {
        self.writes().filter(move |(at, _)| *at == address).map(|(_, value)| value)
    }

    /// Whether the writes so far are exactly `expected`, in order.
    pub fn wrote(&self, expected: &[(u32, u32)]) -> bool {
        self.writes().eq(expected.iter().copied())
    }

    /// How many times `address` was read.
    pub fn reads(&self, address: u32) -> usize {
        self.log().iter().filter(|access| matches!(access, Access::Read(at, ..) if *at == address)).count()
    }

    fn note(&mut self, access: Access) {
        if !self.recording {
            return;
        }
        assert!(self.logged < LOG, "the fake bus records {LOG} accesses");
        self.log[self.logged] = access;
        self.logged += 1;
    }

    fn read(&mut self, address: u32, bits: u8) -> u32 {
        let value = if let Some(index) = self.replies[..self.queued].iter().position(|(at, _)| *at == address) {
            let value = self.replies[index].1;
            self.replies.copy_within(index + 1..self.queued, index);
            self.queued -= 1;
            value
        } else {
            self.get(address)
        };
        let value = if bits == 32 { value } else { value & ((1 << bits) - 1) };
        self.note(Access::Read(address, bits, value));
        value
    }

    fn write(&mut self, address: u32, bits: u8, value: u32) {
        self.set(address, value);
        self.note(Access::Write(address, bits, value));
        if let Some(hook) = self.hook {
            hook(self, address, value);
        }
    }
}

impl Bus for Fake {
    fn read8(&mut self, physical: u32) -> u8 {
        self.read(physical, 8) as u8
    }

    fn read16(&mut self, physical: u32) -> u16 {
        self.read(physical, 16) as u16
    }

    fn read32(&mut self, physical: u32) -> u32 {
        self.read(physical, 32)
    }

    fn write8(&mut self, physical: u32, value: u8) {
        self.write(physical, 8, u32::from(value));
    }

    fn write16(&mut self, physical: u32, value: u16) {
        self.write(physical, 16, u32::from(value));
    }

    fn write32(&mut self, physical: u32, value: u32) {
        self.write(physical, 32, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fake_keeps_cells_and_records_accesses_in_order() {
        let mut bus = Fake::new();
        bus.write32(0x10, 0x1234_5678);
        assert_eq!(bus.read32(0x10), 0x1234_5678);
        assert_eq!(bus.read16(0x10), 0x5678);
        assert_eq!(bus.read8(0x14), 0);
        assert_eq!(
            bus.log(),
            [
                Access::Write(0x10, 32, 0x1234_5678),
                Access::Read(0x10, 32, 0x1234_5678),
                Access::Read(0x10, 16, 0x5678),
                Access::Read(0x14, 8, 0)
            ]
        );
        assert!(bus.wrote(&[(0x10, 0x1234_5678)]));
        bus.clear_log();
        assert!(bus.wrote(&[]));
        bus.record(false);
        bus.write8(0x20, 1);
        assert!(bus.wrote(&[]));
        assert_eq!(bus.get(0x20), 1);
    }

    #[test]
    fn queued_reads_come_first_and_in_order_for_their_address() {
        let mut bus = Fake::new();
        bus.set(0x20, 9);
        bus.reply(0x20, 1);
        bus.reply(0x24, 5);
        bus.reply(0x20, 2);
        assert_eq!([bus.read32(0x20), bus.read32(0x20), bus.read32(0x20)], [1, 2, 9]);
        assert_eq!([bus.read32(0x24), bus.read32(0x24)], [5, 0]);
    }

    #[test]
    fn the_hook_sees_each_write_and_may_change_memory() {
        let mut bus = Fake::new();
        bus.on_write(|bus, address, value| {
            if address == 0x30 {
                bus.set(0x34, value + 1);
            }
        });
        bus.write16(0x30, 41);
        assert_eq!(bus.get(0x34), 42);
        assert!(bus.wrote(&[(0x30, 41)]), "what the hook sets is not a write of the program's");
        assert!(bus.written(0x30).eq([41]));
    }
}
