//! The Gekko's special registers that a program for the console sets: the two hardware
//! implementation registers, the graphics quantization registers that say how a quantized load
//! or store converts, and the write-gather pipe that collects writes to the graphics FIFO.

use crate::bus::Bus;
use crate::map;

/// The decrementer.
pub const DEC: u32 = 22;
/// The time base's lower half, to write.
pub const TBL: u32 = 284;
/// The time base's upper half, to write.
pub const TBU: u32 = 285;
/// The first of the eight graphics quantization registers; the others follow.
pub const GQR0: u32 = 912;
/// Hardware implementation register 2.
pub const HID2: u32 = 920;
/// The write-gather pipe's address.
pub const WPAR: u32 = 921;
/// Hardware implementation register 0.
pub const HID0: u32 = 1008;
/// Hardware implementation register 1: the clock's settings, read only.
pub const HID1: u32 = 1009;
/// The control of the second-level cache.
pub const L2CR: u32 = 1017;

/// `HID0`: the instruction cache is on.
pub const HID0_ICE: u32 = 1 << 15;
/// `HID0`: the data cache is on.
pub const HID0_DCE: u32 = 1 << 14;
/// `HID0`: the instruction cache takes nothing new.
pub const HID0_ILOCK: u32 = 1 << 13;
/// `HID0`: the data cache takes nothing new.
pub const HID0_DLOCK: u32 = 1 << 12;
/// `HID0`: the instruction cache is emptied.
pub const HID0_ICFI: u32 = 1 << 11;
/// `HID0`: the data cache is emptied.
pub const HID0_DCFI: u32 = 1 << 10;

/// `HID2`: a quantized load or store may use a register indexed form.
pub const HID2_LSQE: u32 = 1 << 31;
/// `HID2`: the write-gather pipe is on.
pub const HID2_WPE: u32 = 1 << 30;
/// `HID2`: the paired-single instructions are on.
pub const HID2_PSE: u32 = 1 << 29;
/// `HID2`: the locked cache is on.
pub const HID2_LCE: u32 = 1 << 28;

/// `WPAR`: the pipe holds bytes that have not gone out yet.
pub const WPAR_NOT_EMPTY: u32 = 1 << 0;

/// What a quantized load reads or a quantized store writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantized {
    /// A single-precision float, as it is.
    Float = 0,
    /// An unsigned byte.
    U8 = 4,
    /// An unsigned 16 bits.
    U16 = 5,
    /// A signed byte.
    S8 = 6,
    /// A signed 16 bits.
    S16 = 7,
}

/// A graphics quantization register: what a load reads and the power of two it is divided by,
/// what a store writes and the power of two it is multiplied by. A scale is six signed bits.
pub const fn gqr(load: Quantized, load_scale: i32, store: Quantized, store_scale: i32) -> u32 {
    (load_scale as u32 & 0x3f) << 24 | (load as u32) << 16 | (store_scale as u32 & 0x3f) << 8 | store as u32
}

/// Sets quantization register `n`, 0 to 7.
pub fn set_gqr(bus: &mut impl Bus, n: u32, value: u32) {
    bus.set_spr(GQR0 + (n & 7), value);
}

/// Points the write-gather pipe at the graphics FIFO and turns it on: writes to the FIFO's
/// address are then collected and sent 32 bytes at a time.
pub fn enable_write_gather(bus: &mut impl Bus) {
    bus.set_spr(WPAR, map::FIFO);
    let hid2 = bus.spr(HID2);
    bus.set_spr(HID2, hid2 | HID2_WPE);
}

/// Turns the paired-single instructions and the quantized loads and stores on.
pub fn enable_paired_singles(bus: &mut impl Bus) {
    let hid2 = bus.spr(HID2);
    bus.set_spr(HID2, hid2 | HID2_PSE | HID2_LSQE);
}

/// Whether both caches are on.
pub fn caches_on(bus: &mut impl Bus) -> bool {
    bus.spr(HID0) & (HID0_ICE | HID0_DCE) == HID0_ICE | HID0_DCE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_quantization_register_packs_two_types_and_two_scales() {
        assert_eq!(gqr(Quantized::Float, 0, Quantized::Float, 0), 0);
        assert_eq!(gqr(Quantized::S16, 8, Quantized::U8, 0), 0x0807_0004);
        assert_eq!(gqr(Quantized::U16, -1, Quantized::S8, 63), 0x3f05_3f06);
    }

    #[test]
    fn the_pipe_and_the_paired_singles_are_bits_of_the_second_register() {
        let mut bus = Fake::new();
        bus.set_spr(HID2, HID2_LCE);
        enable_write_gather(&mut bus);
        assert_eq!((bus.spr(WPAR), bus.spr(HID2)), (0x0c00_8000, 0x5000_0000));
        enable_paired_singles(&mut bus);
        assert_eq!(bus.spr(HID2), 0xf000_0000);
        set_gqr(&mut bus, 2, 0x0007_0007);
        assert_eq!(bus.spr(914), 0x0007_0007);
        assert!(!caches_on(&mut bus));
        bus.set_spr(HID0, 0xc000);
        assert!(caches_on(&mut bus));
    }
}
