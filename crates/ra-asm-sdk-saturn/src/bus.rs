//! How a register is reached. Every access function of this crate takes a [`Bus`], so the same
//! code runs on the console and in a test. On the console the bus is [`Mmio`]: a volatile read
//! or write past the processor's cache. In a test it is `fake::Fake`.
//!
//! An address is a physical one, below [`map::CACHE_THROUGH`], or one of the SH-2's own
//! registers at the top of the address space. The console is big-endian: the first byte of a
//! word is its highest.

use crate::map;

/// Reads and writes of 8, 16 and 32 bits at an address.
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
}

impl<B: Bus + ?Sized> Bus for &mut B {
    fn read8(&mut self, address: u32) -> u8 {
        (**self).read8(address)
    }

    fn read16(&mut self, address: u32) -> u16 {
        (**self).read16(address)
    }

    fn read32(&mut self, address: u32) -> u32 {
        (**self).read32(address)
    }

    fn write8(&mut self, address: u32, value: u8) {
        (**self).write8(address, value);
    }

    fn write16(&mut self, address: u32, value: u16) {
        (**self).write16(address, value);
    }

    fn write32(&mut self, address: u32, value: u32) {
        (**self).write32(address, value);
    }
}

/// The console's own bus. A physical address is reached through the cache-through mirror; one
/// of the processor's own registers as it is.
#[derive(Debug)]
pub struct Mmio(());

impl Mmio {
    /// The bus of the console this program runs on.
    ///
    /// # Safety
    ///
    /// The program must run on the console, where the addresses of this crate are what it says
    /// they are. Every address later given to the bus must be one a device or memory answers,
    /// aligned to the width of the access.
    pub const unsafe fn new() -> Self {
        Self(())
    }

    /// The address the processor uses for a bus address.
    const fn address(address: u32) -> usize {
        if address < map::CACHE_THROUGH { map::cache_through(address) as usize } else { address as usize }
    }
}

impl Bus for Mmio {
    fn read8(&mut self, address: u32) -> u8 {
        // SAFETY: `new`'s caller said the address is the console's.
        unsafe { core::ptr::read_volatile(Self::address(address) as *const u8) }
    }

    fn read16(&mut self, address: u32) -> u16 {
        // SAFETY: `new`'s caller said the address is the console's.
        unsafe { core::ptr::read_volatile(Self::address(address) as *const u16) }
    }

    fn read32(&mut self, address: u32) -> u32 {
        // SAFETY: `new`'s caller said the address is the console's.
        unsafe { core::ptr::read_volatile(Self::address(address) as *const u32) }
    }

    fn write8(&mut self, address: u32, value: u8) {
        // SAFETY: `new`'s caller said the address is the console's.
        unsafe { core::ptr::write_volatile(Self::address(address) as *mut u8, value) }
    }

    fn write16(&mut self, address: u32, value: u16) {
        // SAFETY: `new`'s caller said the address is the console's.
        unsafe { core::ptr::write_volatile(Self::address(address) as *mut u16, value) }
    }

    fn write32(&mut self, address: u32, value: u32) {
        // SAFETY: `new`'s caller said the address is the console's.
        unsafe { core::ptr::write_volatile(Self::address(address) as *mut u32, value) }
    }
}

/// A device did not come to the state waited for within the reads a caller allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stuck {
    /// The register that was read.
    pub register: u32,
    /// What it last held.
    pub value: u32,
}

/// Reads the byte at `register` until its `mask` bits are `want`, at most `limit` times, and
/// gives the last value read.
pub fn wait8(bus: &mut impl Bus, register: u32, mask: u8, want: u8, limit: u32) -> Result<u8, Stuck> {
    let mut value = 0;
    for _ in 0..limit {
        value = bus.read8(register);
        if value & mask == want {
            return Ok(value);
        }
    }
    Err(Stuck { register, value: u32::from(value) })
}

/// Reads the 16 bits at `register` until their `mask` bits are `want`, at most `limit` times,
/// and gives the last value read.
pub fn wait16(bus: &mut impl Bus, register: u32, mask: u16, want: u16, limit: u32) -> Result<u16, Stuck> {
    let mut value = 0;
    for _ in 0..limit {
        value = bus.read16(register);
        if value & mask == want {
            return Ok(value);
        }
    }
    Err(Stuck { register, value: u32::from(value) })
}

/// Reads the 32 bits at `register` until their `mask` bits are `want`, at most `limit` times,
/// and gives the last value read.
pub fn wait32(bus: &mut impl Bus, register: u32, mask: u32, want: u32, limit: u32) -> Result<u32, Stuck> {
    let mut value = 0;
    for _ in 0..limit {
        value = bus.read32(register);
        if value & mask == want {
            return Ok(value);
        }
    }
    Err(Stuck { register, value })
}

/// Writes `bytes` from `address` on, 16 bits at a time; `address` is even, and a last odd byte
/// is written alone.
pub fn write_bytes(bus: &mut impl Bus, address: u32, bytes: &[u8]) {
    let mut at = address;
    let (pairs, rest) = bytes.as_chunks::<2>();
    for pair in pairs {
        bus.write16(at, u16::from_be_bytes(*pair));
        at += 2;
    }
    if let [last] = rest {
        bus.write8(at, *last);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w8, w16};

    #[test]
    fn a_wait_reads_until_the_bits_match_and_gives_up_at_its_limit() {
        let mut bus = Fake::new();
        bus.reply(0x100, 3);
        bus.reply(0x100, 1);
        assert_eq!(wait8(&mut bus, 0x100, 1, 0, 8), Ok(0));
        assert_eq!(bus.reads(0x100), 3);
        bus.set8(0x100, 1);
        assert_eq!(wait8(&mut bus, 0x100, 1, 0, 4), Err(Stuck { register: 0x100, value: 1 }));
        assert_eq!(wait8(&mut bus, 0x100, 1, 1, 4), Ok(1));
        bus.set16(0x200, 0x8000);
        assert_eq!(wait16(&mut bus, 0x200, 0x8000, 0x8000, 1), Ok(0x8000));
        assert_eq!(wait32(&mut bus, 0x300, 1, 1, 2), Err(Stuck { register: 0x300, value: 0 }));
    }

    #[test]
    fn bytes_go_out_as_big_endian_pairs() {
        let mut bus = Fake::new();
        write_bytes(&mut bus, 0x400, &[1, 2, 3, 4, 5]);
        assert!(bus.wrote(&[w16(0x400, 0x0102), w16(0x402, 0x0304), w8(0x404, 5)]));
        assert_eq!(bus.get32(0x400), 0x0102_0304);
    }

    #[test]
    fn the_console_reaches_memory_past_the_cache_and_its_own_registers_as_they_are() {
        assert_eq!(Mmio::address(0x05f8_0000), 0x25f8_0000);
        assert_eq!(Mmio::address(0xffff_fe10), 0xffff_fe10);
    }
}
