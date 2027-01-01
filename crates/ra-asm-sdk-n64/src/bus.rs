//! How a register is reached. Every access function of this crate takes a [`Bus`], so the same
//! code runs on the console and in a test. On the console the bus is [`Kseg1`]: a volatile read
//! or write of a word through the uncached segment. In a test it is [`crate::fake::Fake`].
//!
//! A bus takes physical addresses and moves whole words. RDRAM is reached the same way as a
//! register, so a buffer a device fills by itself is read past the processor's caches.

use crate::map;

/// A way to read and write the words at physical addresses.
pub trait Bus {
    /// The word at `physical`.
    fn read(&mut self, physical: u32) -> u32;
    /// Puts `value` in the word at `physical`.
    fn write(&mut self, physical: u32, value: u32);
}

impl<B: Bus + ?Sized> Bus for &mut B {
    fn read(&mut self, physical: u32) -> u32 {
        (**self).read(physical)
    }

    fn write(&mut self, physical: u32, value: u32) {
        (**self).write(physical, value);
    }
}

/// The console's own bus: the uncached segment.
#[derive(Debug)]
pub struct Kseg1(());

impl Kseg1 {
    /// The console's bus.
    ///
    /// # Safety
    ///
    /// The program must be running on the console in kernel mode, where the uncached segment is
    /// the hardware. Every address later given to the bus must be a word-aligned one that a
    /// device or RDRAM answers.
    pub const unsafe fn new() -> Self {
        Self(())
    }
}

impl Bus for Kseg1 {
    fn read(&mut self, physical: u32) -> u32 {
        let pointer = map::kseg1(physical) as usize as *const u32;
        // SAFETY: `new`'s caller promised the console and a valid address; a register must be read once.
        unsafe { pointer.read_volatile() }
    }

    fn write(&mut self, physical: u32, value: u32) {
        let pointer = map::kseg1(physical) as usize as *mut u32;
        // SAFETY: `new`'s caller promised the console and a valid address; a register must be written once.
        unsafe { pointer.write_volatile(value) }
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

/// Reads `register` until none of `mask`'s bits is set, at most `limit` times, and gives the
/// last value read.
pub fn wait_clear(bus: &mut impl Bus, register: u32, mask: u32, limit: u32) -> Result<u32, Stuck> {
    wait(bus, register, limit, |value| value & mask == 0)
}

/// Reads `register` until any of `mask`'s bits is set, at most `limit` times, and gives the last
/// value read.
pub fn wait_set(bus: &mut impl Bus, register: u32, mask: u32, limit: u32) -> Result<u32, Stuck> {
    wait(bus, register, limit, |value| value & mask != 0)
}

fn wait(bus: &mut impl Bus, register: u32, limit: u32, done: impl Fn(u32) -> bool) -> Result<u32, Stuck> {
    let mut value = 0;
    for _ in 0..limit {
        value = bus.read(register);
        if done(value) {
            return Ok(value);
        }
    }
    Err(Stuck { register, value })
}

/// Writes `bytes` to RDRAM from `physical` on, a word at a time, the first byte the highest. A
/// last part shorter than a word is padded with zeros.
pub fn write_bytes(bus: &mut impl Bus, physical: u32, bytes: &[u8]) {
    let mut at = physical;
    for chunk in bytes.chunks(4) {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        bus.write(at, u32::from_be_bytes(word));
        at += 4;
    }
}

/// Reads `bytes.len()` bytes of RDRAM from `physical` on, a word at a time.
pub fn read_bytes(bus: &mut impl Bus, physical: u32, bytes: &mut [u8]) {
    let mut at = physical;
    for chunk in bytes.chunks_mut(4) {
        let word = bus.read(at).to_be_bytes();
        chunk.copy_from_slice(&word[..chunk.len()]);
        at += 4;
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
    }

    #[test]
    fn bytes_go_to_memory_as_big_endian_words() {
        let mut bus = Fake::new();
        write_bytes(&mut bus, 0x200, &[1, 2, 3, 4, 5, 6]);
        assert_eq!((bus.get(0x200), bus.get(0x204)), (0x0102_0304, 0x0506_0000));
        let mut back = [0; 6];
        read_bytes(&mut bus, 0x200, &mut back);
        assert_eq!(back, [1, 2, 3, 4, 5, 6]);
    }
}
