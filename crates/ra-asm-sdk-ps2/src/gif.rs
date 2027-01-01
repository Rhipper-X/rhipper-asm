//! The GIF: the interface in front of the Graphics Synthesizer, and the packets it takes.
//!
//! A packet is a tag, one quadword, and the data the tag describes. The tag says how many times
//! its list of registers is gone through and in which of three forms the data comes: packed, a
//! quadword a register, each with a layout of its own; a register list, 64 bits a register; or
//! image data for a transfer that was set up. A quadword is written here as its low and its high
//! half.

use crate::bus::Bus;
use crate::gs::reg;

/// The control register: a one in bit 0 resets the interface and drops the packet in it.
pub const GIF_CTRL: u32 = 0x1000_3000;
/// The mode register.
pub const GIF_MODE: u32 = 0x1000_3010;
/// The status.
pub const GIF_STAT: u32 = 0x1000_3020;
/// The tag in flight, four words from here. Unchecked.
pub const GIF_TAG0: u32 = 0x1000_3040;
/// The counter of the packet in flight. Unchecked.
pub const GIF_CNT: u32 = 0x1000_3080;
/// The third path's counter. Unchecked.
pub const GIF_P3CNT: u32 = 0x1000_3090;
/// The third path's tag. Unchecked.
pub const GIF_P3TAG: u32 = 0x1000_30a0;

/// The bit of [`GIF_CTRL`] that resets the interface.
pub const CTRL_RESET: u32 = 1 << 0;
/// The bit of [`GIF_MODE`] that masks the third path between two packets.
pub const MODE_MASK_PATH3: u32 = 1 << 0;
/// The bit of [`GIF_MODE`] for the intermittent mode of the third path.
pub const MODE_INTERMITTENT: u32 = 1 << 2;
/// The bit of [`GIF_STAT`] that says the second vector unit's interface masks the third path.
pub const STAT_MASKED_BY_VIF: u32 = 1 << 1;
/// The bits of [`GIF_STAT`] that are set while a packet is in flight.
pub const STAT_ACTIVE: u32 = 0xe00;
/// Where the quadwords in the FIFO are counted in [`GIF_STAT`], five bits from here.
pub const STAT_FIFO_SHIFT: u32 = 24;

/// The forms a tag's data comes in.
pub mod format {
    /// A quadword a register, each register with its own layout.
    pub const PACKED: u64 = 0;
    /// 64 bits a register, two to a quadword.
    pub const REGLIST: u64 = 1;
    /// Image data: the tag's loop count is the quadwords of it.
    pub const IMAGE: u64 = 2;
}

/// The most a tag's loop count can be.
pub const LOOPS_MAX: u32 = 0x7fff;

/// A tag: `loops` goes through `registers`, each a general register's address below sixteen, in
/// `format`. `end` marks the last tag of a packet. `prim`, when given, is written to `PRIM`
/// before the data of a packed tag.
///
/// # Panics
///
/// When there are more than sixteen registers, or `loops` is more than [`LOOPS_MAX`].
pub const fn tag(loops: u32, end: bool, prim: Option<u64>, format: u64, registers: &[u8]) -> [u64; 2] {
    assert!(loops <= LOOPS_MAX && registers.len() <= 16);
    let mut low = loops as u64 | (end as u64) << 15 | (format & 3) << 58 | ((registers.len() & 15) as u64) << 60;
    if let Some(prim) = prim {
        low |= 1 << 46 | (prim & 0x7ff) << 47;
    }
    let mut high = 0;
    let mut n = 0;
    while n < registers.len() {
        high |= ((registers[n] & 15) as u64) << (4 * n);
        n += 1;
    }
    [low, high]
}

/// The tag of `count` writes of any register, each a quadword made by [`packed_ad`]; the last
/// of its packet.
pub const fn ad_tag(count: u32) -> [u64; 2] {
    tag(count, true, None, format::PACKED, &[reg::A_D])
}

/// The tag of `quadwords` of image data; the last of its packet.
pub const fn image_tag(quadwords: u32) -> [u64; 2] {
    tag(quadwords, true, None, format::IMAGE, &[])
}

/// A write of the general register at `register` with `value`, as the data of an `A+D` entry.
pub const fn packed_ad(register: u8, value: u64) -> [u64; 2] {
    [value, register as u64]
}

/// `RGBAQ` in the packed form: the four parts of the colour. `Q` stays what the last packed `ST`
/// set.
pub const fn packed_rgbaq(r: u8, g: u8, b: u8, a: u8) -> [u64; 2] {
    [r as u64 | (g as u64) << 32, b as u64 | (a as u64) << 32]
}

/// `ST` in the packed form, with the `Q` that goes with it: three floats by their bits.
pub const fn packed_st(s: u32, t: u32, q: u32) -> [u64; 2] {
    [s as u64 | (t as u64) << 32, q as u64]
}

/// `UV` in the packed form: texel coordinates with four bits of fraction.
pub const fn packed_uv(u: u16, v: u16) -> [u64; 2] {
    [(u & 0x3fff) as u64 | ((v & 0x3fff) as u64) << 32, 0]
}

/// `XYZ2` in the packed form: the place with four bits of fraction, the depth, and whether the
/// vertex draws nothing (which makes it `XYZ3`).
pub const fn packed_xyz2(x: u16, y: u16, z: u32, no_kick: bool) -> [u64; 2] {
    [x as u64 | (y as u64) << 32, z as u64 | (no_kick as u64) << 47]
}

/// `XYZF2` in the packed form: as [`packed_xyz2`] with 24 bits of depth and the fog.
pub const fn packed_xyzf2(x: u16, y: u16, z: u32, fog: u8, no_kick: bool) -> [u64; 2] {
    [x as u64 | (y as u64) << 32, ((z & 0xff_ffff) as u64) << 4 | (fog as u64) << 36 | (no_kick as u64) << 47]
}

/// Resets the interface.
pub fn reset(bus: &mut impl Bus) {
    bus.write32(GIF_CTRL, CTRL_RESET);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_tag_has_its_loops_its_form_and_its_registers() {
        // The tags the machine's own tests feed its synthesizer.
        assert_eq!(ad_tag(1), [1 | 0x8000 | 1 << 60, 0xe]);
        assert_eq!(tag(3, true, None, format::PACKED, &[reg::RGBAQ, reg::XYZ2]), [3 | 0x8000 | 2 << 60, 0x51]);
        assert_eq!(image_tag(1), [1 | 0x8000 | 2 << 58, 0]);
        assert_eq!(tag(2, false, Some(6), format::PACKED, &[reg::XYZ2]), [2 | 1 << 46 | 6 << 47 | 1 << 60, 5]);
        assert_eq!(tag(1, false, None, format::REGLIST, &[0; 16])[0] >> 58, 1, "sixteen registers are a count of zero");
    }

    #[test]
    fn packed_data_has_each_registers_own_layout() {
        assert_eq!(packed_ad(0x4c, 0x1234), [0x1234, 0x4c]);
        assert_eq!(packed_rgbaq(1, 2, 3, 4), [1 | 2 << 32, 3 | 4 << 32]);
        assert_eq!(packed_st(0x3f80_0000, 0x4000_0000, 0x3f00_0000), [0x4000_0000_3f80_0000, 0x3f00_0000]);
        assert_eq!(packed_uv(0x20, 0x7fff), [0x20 | 0x3fff << 32, 0]);
        assert_eq!(packed_xyz2(0x10, 0x20, 0xffff_ffff, false), [0x10 | 0x20 << 32, 0xffff_ffff]);
        assert_eq!(packed_xyz2(0, 0, 0, true), [0, 1 << 47]);
        assert_eq!(packed_xyzf2(1, 2, 0x12_3456, 0x80, false), [1 | 2 << 32, 0x12_3456 << 4 | 0x80 << 36]);
    }

    #[test]
    fn a_reset_is_one_write() {
        let mut bus = Fake::new();
        reset(&mut bus);
        assert!(bus.wrote(&[(GIF_CTRL, 32, 1)]));
    }
}
