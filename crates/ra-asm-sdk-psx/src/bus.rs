//! How a register is reached. Every access function of this crate takes a [`Bus`], so the same
//! code runs on the console and in a test. On the console the bus is [`Kseg1`]: a volatile read
//! or write through the uncached segment. In a test it is [`crate::fake::Fake`], or the
//! repository's emulated machine.
//!
//! A bus takes physical addresses. The console's devices differ in width: the CD-ROM
//! controller's registers are a byte each, the sound unit's sixteen bits, the rest a word, so a
//! bus moves all three.

use crate::map;

/// A way to read and write bytes, halfwords and words at physical addresses. Multi-byte values
/// are little-endian, as the console is.
pub trait Bus {
    /// The byte at `physical`.
    fn read8(&mut self, physical: u32) -> u8;
    /// The halfword at `physical`.
    fn read16(&mut self, physical: u32) -> u16;
    /// The word at `physical`.
    fn read32(&mut self, physical: u32) -> u32;
    /// Puts `value` in the byte at `physical`.
    fn write8(&mut self, physical: u32, value: u8);
    /// Puts `value` in the halfword at `physical`.
    fn write16(&mut self, physical: u32, value: u16);
    /// Puts `value` in the word at `physical`.
    fn write32(&mut self, physical: u32, value: u32);
}

impl<B: Bus + ?Sized> Bus for &mut B {
    fn read8(&mut self, physical: u32) -> u8 {
        (**self).read8(physical)
    }

    fn read16(&mut self, physical: u32) -> u16 {
        (**self).read16(physical)
    }

    fn read32(&mut self, physical: u32) -> u32 {
        (**self).read32(physical)
    }

    fn write8(&mut self, physical: u32, value: u8) {
        (**self).write8(physical, value);
    }

    fn write16(&mut self, physical: u32, value: u16) {
        (**self).write16(physical, value);
    }

    fn write32(&mut self, physical: u32, value: u32) {
        (**self).write32(physical, value);
    }
}

/// The console's own bus: the uncached segment. The cache control register, which is in no
/// segment, is reached at its own address.
#[derive(Debug)]
pub struct Kseg1(());

impl Kseg1 {
    /// The console's bus.
    ///
    /// # Safety
    ///
    /// The program must be running on the console in kernel mode, where the uncached segment is
    /// the hardware. Every address later given to the bus must be one a device or the RAM
    /// answers, aligned to the access's width.
    pub const unsafe fn new() -> Self {
        Self(())
    }

    fn pointer(physical: u32) -> usize {
        if physical == map::CACHE_CONTROL { physical as usize } else { map::kseg1(physical) as usize }
    }
}

impl Bus for Kseg1 {
    fn read8(&mut self, physical: u32) -> u8 {
        // SAFETY: `new`'s caller promised the console and a valid address; a register is read once.
        unsafe { (Self::pointer(physical) as *const u8).read_volatile() }
    }

    fn read16(&mut self, physical: u32) -> u16 {
        // SAFETY: as `read8`.
        unsafe { (Self::pointer(physical) as *const u16).read_volatile() }
    }

    fn read32(&mut self, physical: u32) -> u32 {
        // SAFETY: as `read8`.
        unsafe { (Self::pointer(physical) as *const u32).read_volatile() }
    }

    fn write8(&mut self, physical: u32, value: u8) {
        // SAFETY: `new`'s caller promised the console and a valid address; a register is written once.
        unsafe { (Self::pointer(physical) as *mut u8).write_volatile(value) }
    }

    fn write16(&mut self, physical: u32, value: u16) {
        // SAFETY: as `write8`.
        unsafe { (Self::pointer(physical) as *mut u16).write_volatile(value) }
    }

    fn write32(&mut self, physical: u32, value: u32) {
        // SAFETY: as `write8`.
        unsafe { (Self::pointer(physical) as *mut u32).write_volatile(value) }
    }
}

/// A device did not come free within the reads a caller allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stuck {
    /// The register that was read.
    pub register: u32,
    /// What it last held.
    pub value: u32,
}

/// Reads the word at `register` until none of `mask`'s bits is set, at most `limit` times, and
/// gives the last value read.
pub fn wait_clear(bus: &mut impl Bus, register: u32, mask: u32, limit: u32) -> Result<u32, Stuck> {
    wait(register, limit, || bus.read32(register), |value| value & mask == 0)
}

/// Reads the word at `register` until any of `mask`'s bits is set, at most `limit` times, and
/// gives the last value read.
pub fn wait_set(bus: &mut impl Bus, register: u32, mask: u32, limit: u32) -> Result<u32, Stuck> {
    wait(register, limit, || bus.read32(register), |value| value & mask != 0)
}

/// [`wait_clear`] for a register of sixteen bits.
pub fn wait_clear16(bus: &mut impl Bus, register: u32, mask: u16, limit: u32) -> Result<u16, Stuck> {
    wait(register, limit, || u32::from(bus.read16(register)), |value| value & u32::from(mask) == 0).map(|value| value as u16)
}

/// [`wait_set`] for a register of sixteen bits.
pub fn wait_set16(bus: &mut impl Bus, register: u32, mask: u16, limit: u32) -> Result<u16, Stuck> {
    wait(register, limit, || u32::from(bus.read16(register)), |value| value & u32::from(mask) != 0).map(|value| value as u16)
}

fn wait(register: u32, limit: u32, mut read: impl FnMut() -> u32, done: impl Fn(u32) -> bool) -> Result<u32, Stuck> {
    let mut value = 0;
    for _ in 0..limit {
        value = read();
        if done(value) {
            return Ok(value);
        }
    }
    Err(Stuck { register, value })
}

/// Writes `bytes` to the RAM from `physical` on, a byte at a time.
pub fn write_bytes(bus: &mut impl Bus, physical: u32, bytes: &[u8]) {
    for (at, &byte) in (physical..).zip(bytes) {
        bus.write8(at, byte);
    }
}

/// Reads `bytes.len()` bytes of the RAM from `physical` on, a byte at a time.
pub fn read_bytes(bus: &mut impl Bus, physical: u32, bytes: &mut [u8]) {
    for (at, byte) in (physical..).zip(bytes) {
        *byte = bus.read8(at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_wait_reads_until_the_bits_clear_and_gives_up_at_its_limit() {
        let mut bus = Fake::new();
        bus.reply(0x100, 3);
        bus.reply(0x100, 1);
        assert_eq!(wait_clear(&mut bus, 0x100, 1, 8), Ok(0));
        assert_eq!(bus.reads(0x100), 3);
        bus.set(0x100, 1);
        assert_eq!(wait_clear(&mut bus, 0x100, 1, 4), Err(Stuck { register: 0x100, value: 1 }));
        assert_eq!(wait_set(&mut bus, 0x100, 1, 4), Ok(1));
        assert_eq!(wait_set16(&mut bus, 0x100, 2, 2), Err(Stuck { register: 0x100, value: 1 }));
        assert_eq!(wait_clear16(&mut bus, 0x100, 2, 2), Ok(1));
    }

    #[test]
    fn bytes_go_to_memory_one_by_one() {
        let mut bus = Fake::new();
        write_bytes(&mut bus, 0x200, &[1, 2, 3]);
        assert_eq!((bus.get(0x200), bus.get(0x201), bus.get(0x202)), (1, 2, 3));
        let mut back = [0; 3];
        read_bytes(&mut bus, 0x200, &mut back);
        assert_eq!(back, [1, 2, 3]);
    }
}
