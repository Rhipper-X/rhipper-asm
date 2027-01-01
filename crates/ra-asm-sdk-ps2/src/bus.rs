//! How a register is reached. Every access function of this crate takes a [`Bus`], so the same
//! code runs on the console and in a test. On the console the bus is [`Direct`]: a volatile read
//! or write at the address, main memory through its uncached copy. In a test it is
//! [`crate::fake::Fake`].
//!
//! A bus takes physical addresses. The registers are 32 or 64 bits wide and a program reads and
//! writes them so; the four FIFOs take a quadword, which is what the 128-bit accesses are for.
//! Main memory is reached the same way as a register, so what a DMA channel is about to read is
//! in memory and not in a cache. Everything is little-endian.

use crate::map;

/// A way to read and write at physical addresses, in every width the console has.
pub trait Bus {
    /// The byte at `physical`.
    fn read8(&mut self, physical: u32) -> u8;
    /// The 16 bits at `physical`.
    fn read16(&mut self, physical: u32) -> u16;
    /// The 32 bits at `physical`.
    fn read32(&mut self, physical: u32) -> u32;
    /// The 64 bits at `physical`.
    fn read64(&mut self, physical: u32) -> u64;
    /// The quadword at `physical`.
    fn read128(&mut self, physical: u32) -> u128;
    /// Puts a byte at `physical`.
    fn write8(&mut self, physical: u32, value: u8);
    /// Puts 16 bits at `physical`.
    fn write16(&mut self, physical: u32, value: u16);
    /// Puts 32 bits at `physical`.
    fn write32(&mut self, physical: u32, value: u32);
    /// Puts 64 bits at `physical`.
    fn write64(&mut self, physical: u32, value: u64);
    /// Puts a quadword at `physical`.
    fn write128(&mut self, physical: u32, value: u128);
}

macro_rules! forward {
    ($($read:ident, $write:ident, $ty:ty;)*) => {
        impl<B: Bus + ?Sized> Bus for &mut B {
            $(
                fn $read(&mut self, physical: u32) -> $ty {
                    (**self).$read(physical)
                }

                fn $write(&mut self, physical: u32, value: $ty) {
                    (**self).$write(physical, value);
                }
            )*
        }

        impl Bus for Direct {
            $(
                fn $read(&mut self, physical: u32) -> $ty {
                    let pointer = map::uncached(physical) as usize as *const $ty;
                    // SAFETY: `new`'s caller promised the console and a valid address; a register must be read once.
                    unsafe { pointer.read_volatile() }
                }

                fn $write(&mut self, physical: u32, value: $ty) {
                    let pointer = map::uncached(physical) as usize as *mut $ty;
                    // SAFETY: `new`'s caller promised the console and a valid address; a register must be written once.
                    unsafe { pointer.write_volatile(value) }
                }
            )*
        }
    };
}

/// The console's own bus: the address itself, and main memory past the caches.
///
/// A FIFO wants its quadword in one store. Whether a 128-bit volatile access is one depends on
/// the compiler that builds this crate for the console; nothing in this crate writes a FIFO, it
/// sends its packets from memory through a DMA channel.
#[derive(Debug)]
pub struct Direct(());

impl Direct {
    /// The console's bus.
    ///
    /// # Safety
    ///
    /// The program must be running on the console. Every address later given to the bus must be
    /// one a device or memory answers, aligned to the width of the access.
    pub const unsafe fn new() -> Self {
        Self(())
    }
}

forward! {
    read8, write8, u8;
    read16, write16, u16;
    read32, write32, u32;
    read64, write64, u64;
    read128, write128, u128;
}

/// A device did not come free within the reads a caller allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stuck {
    /// The register that was read.
    pub register: u32,
    /// What it last held.
    pub value: u32,
}

/// Reads the 32-bit `register` until none of `mask`'s bits is set, at most `limit` times, and
/// gives the last value read.
pub fn wait_clear(bus: &mut impl Bus, register: u32, mask: u32, limit: u32) -> Result<u32, Stuck> {
    wait(bus, register, limit, |value| value & mask == 0)
}

/// Reads the 32-bit `register` until any of `mask`'s bits is set, at most `limit` times, and
/// gives the last value read.
pub fn wait_set(bus: &mut impl Bus, register: u32, mask: u32, limit: u32) -> Result<u32, Stuck> {
    wait(bus, register, limit, |value| value & mask != 0)
}

fn wait(bus: &mut impl Bus, register: u32, limit: u32, done: impl Fn(u32) -> bool) -> Result<u32, Stuck> {
    let mut value = 0;
    for _ in 0..limit {
        value = bus.read32(register);
        if done(value) {
            return Ok(value);
        }
    }
    Err(Stuck { register, value })
}

/// Writes `bytes` to memory from `physical` on: eight at a time while there are eight, then one
/// at a time. `physical` must be a multiple of eight.
pub fn write_bytes(bus: &mut impl Bus, physical: u32, bytes: &[u8]) {
    let mut at = physical;
    let (whole, rest) = bytes.as_chunks::<8>();
    for chunk in whole {
        bus.write64(at, u64::from_le_bytes(*chunk));
        at += 8;
    }
    for byte in rest {
        bus.write8(at, *byte);
        at += 1;
    }
}

/// Reads `bytes.len()` bytes of memory from `physical` on, as [`write_bytes`] writes them.
pub fn read_bytes(bus: &mut impl Bus, physical: u32, bytes: &mut [u8]) {
    let mut at = physical;
    let (whole, rest) = bytes.as_chunks_mut::<8>();
    for chunk in whole {
        *chunk = bus.read64(at).to_le_bytes();
        at += 8;
    }
    for byte in rest {
        *byte = bus.read8(at);
        at += 1;
    }
}

/// Writes quadwords to memory from `physical` on, each as its low and its high half.
pub fn write_quadwords(bus: &mut impl Bus, physical: u32, quadwords: &[[u64; 2]]) {
    let mut at = physical;
    for [low, high] in quadwords {
        bus.write64(at, *low);
        bus.write64(at + 8, *high);
        at += 16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Fake};

    #[test]
    fn a_wait_reads_until_the_bits_clear_and_gives_up_at_its_limit() {
        let mut bus = Fake::new();
        bus.reply(0x100, 3);
        bus.reply(0x100, 1);
        assert_eq!(wait_clear(&mut bus, 0x100, 1, 8), Ok(0));
        assert_eq!(bus.reads(0x100), 3);
        bus.set(0x100, 32, 1);
        assert_eq!(wait_clear(&mut bus, 0x100, 1, 4), Err(Stuck { register: 0x100, value: 1 }));
        assert_eq!(wait_set(&mut bus, 0x100, 1, 4), Ok(1));
    }

    #[test]
    fn bytes_go_to_memory_little_endian_eight_at_a_time() {
        let mut bus = Fake::new();
        write_bytes(&mut bus, 0x200, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(bus.log(), [Access::Write(0x200, 64, 0x0807_0605_0403_0201), Access::Write(0x208, 8, 9), Access::Write(0x209, 8, 10)]);
        assert_eq!(bus.get(0x204, 32), 0x0807_0605);
        let mut back = [0; 10];
        read_bytes(&mut bus, 0x200, &mut back);
        assert_eq!(back, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    }

    #[test]
    fn a_quadword_is_its_two_halves_in_memory() {
        let mut bus = Fake::new();
        write_quadwords(&mut bus, 0x300, &[[1, 2], [3, 4]]);
        assert_eq!(bus.get(0x300, 128), 1 | 2 << 64);
        assert_eq!(bus.read128(0x310), 3 | 4 << 64);
        assert_eq!(bus.read16(0x318), 4);
    }

    #[test]
    fn a_borrowed_bus_is_a_bus() {
        fn through(mut bus: impl Bus) {
            bus.write32(0x10, 7);
        }
        let mut bus = Fake::new();
        through(&mut bus);
        assert_eq!(bus.read32(0x10), 7);
    }
}
