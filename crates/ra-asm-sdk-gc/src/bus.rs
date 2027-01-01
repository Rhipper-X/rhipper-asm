//! How the hardware is reached. Every access function of this crate takes a [`Bus`], so the
//! same code runs on the console and in a test. On the console the bus is [`Mmio`]: a volatile
//! read or write through the uncached mirror, and the processor's own registers through three
//! instructions the program's startup code brings. In a test it is `fake::Fake`.
//!
//! An address is a physical one. The console is big-endian: the first byte of a word is its
//! highest.

use crate::map;

/// Reads and writes of 8, 16 and 32 bits at a physical address, and the Gekko's own registers.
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
    /// Reads the special register of this number.
    fn spr(&mut self, number: u32) -> u32;
    /// Writes the special register of this number.
    fn set_spr(&mut self, number: u32, value: u32);
    /// Reads the 64 bits of the time base.
    fn time_base(&mut self) -> u64;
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

    fn spr(&mut self, number: u32) -> u32 {
        (**self).spr(number)
    }

    fn set_spr(&mut self, number: u32, value: u32) {
        (**self).set_spr(number, value);
    }

    fn time_base(&mut self) -> u64 {
        (**self).time_base()
    }
}

/// The three things the bus needs that take an instruction Rust cannot write: the program's
/// startup code brings them.
#[derive(Debug, Clone, Copy)]
pub struct Cpu {
    /// Runs `mfspr` for the register of this number.
    pub mfspr: fn(u32) -> u32,
    /// Runs `mtspr` for the register of this number.
    pub mtspr: fn(u32, u32),
    /// Reads the time base: its upper half, its lower half, and the upper again until the two
    /// upper halves agree.
    pub mftb: fn() -> u64,
}

/// The console's own bus: the uncached mirror of physical memory.
#[derive(Debug, Clone, Copy)]
pub struct Mmio {
    cpu: Cpu,
}

impl Mmio {
    /// The bus of the console this program runs on.
    ///
    /// # Safety
    ///
    /// The program must run on the console in supervisor mode, with the uncached mirror mapped
    /// as the boot ROM leaves it. Every address later given to the bus must be one a device or
    /// memory answers, aligned to the width of the access.
    pub const unsafe fn new(cpu: Cpu) -> Self {
        Self { cpu }
    }

    /// The address the processor uses for a physical address.
    const fn address(address: u32) -> usize {
        map::uncached(address) as usize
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

    fn spr(&mut self, number: u32) -> u32 {
        (self.cpu.mfspr)(number)
    }

    fn set_spr(&mut self, number: u32, value: u32) {
        (self.cpu.mtspr)(number, value);
    }

    fn time_base(&mut self) -> u64 {
        (self.cpu.mftb)()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_wait_reads_until_the_bits_match_and_gives_up_at_its_limit() {
        let mut bus = Fake::new();
        bus.reply(0x100, 3);
        bus.reply(0x100, 1);
        assert_eq!(wait32(&mut bus, 0x100, 1, 0, 8), Ok(0));
        assert_eq!(bus.reads(0x100), 3);
        bus.set32(0x100, 1);
        assert_eq!(wait32(&mut bus, 0x100, 1, 0, 4), Err(Stuck { register: 0x100, value: 1 }));
        bus.set16(0x200, 0x8000);
        assert_eq!(wait16(&mut bus, 0x200, 0x8000, 0x8000, 1), Ok(0x8000));
        assert_eq!(wait16(&mut bus, 0x200, 0x8000, 0, 2), Err(Stuck { register: 0x200, value: 0x8000 }));
    }

    #[test]
    fn the_console_reaches_everything_through_the_uncached_mirror() {
        assert_eq!(Mmio::address(0x0c00_2000), 0xcc00_2000);
        assert_eq!(Mmio::address(0x0012_3456), 0xc012_3456);
    }

    #[test]
    fn the_processors_registers_go_through_the_startup_codes_functions() {
        let cpu = Cpu { mfspr: |number| number + 1, mtspr: |_, _| (), mftb: || 0x1_0000_0002 };
        // SAFETY: only the three functions are used, which touch no memory.
        let mut bus = unsafe { Mmio::new(cpu) };
        assert_eq!(bus.spr(1008), 1009);
        bus.set_spr(1008, 0);
        assert_eq!(bus.time_base(), 0x1_0000_0002);
    }
}
