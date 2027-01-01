//! The video interface: it reads the external frame buffer from main memory and makes the
//! video signal of it. The registers are 16 bits, many of them halves of a 32-bit pair; this
//! layer writes a pair at once.
//!
//! The external frame buffer holds two pixels in four bytes: the first pixel's luma, the blue
//! difference of both, the second's luma, the red difference of both. [`yuyv`] makes such a
//! pair from two colours.
//!
//! The timing of a video mode is a table of all the interface's registers. One is here,
//! [`NTSC_480I`]; the others are not.

use crate::bus::Bus;
use crate::map::VI;

/// The vertical timing, 16 bits: the active lines of a field and the equalization pulses.
pub const VTR: u32 = VI;
/// The display configuration, 16 bits.
pub const DCR: u32 = VI + 0x02;
/// The horizontal timing, two registers of 32 bits.
pub const HTR0: u32 = VI + 0x04;
/// The odd field's vertical timing, 32 bits; the even field's follows.
pub const VTO: u32 = VI + 0x0c;
/// The odd field's burst blanking, 32 bits; the even field's follows.
pub const BBEI: u32 = VI + 0x14;
/// The top field's frame buffer, 32 bits; see [`frame_buffer`].
pub const TFBL: u32 = VI + 0x1c;
/// The bottom field's frame buffer, 32 bits.
pub const BFBL: u32 = VI + 0x24;
/// The line the beam is on, 16 bits, counted from one.
pub const DPV: u32 = VI + 0x2c;
/// The place of the beam in its line, 16 bits, counted from one.
pub const DPH: u32 = VI + 0x2e;
/// The first of the four display interrupts, 32 bits each.
pub const DI0: u32 = VI + 0x30;
/// The frame buffer's stride and the width read, 16 bits.
pub const HSW: u32 = VI + 0x48;
/// The horizontal scaling, 16 bits.
pub const HSR: u32 = VI + 0x4a;
/// The clock select, 16 bits.
pub const VICLK: u32 = VI + 0x6c;
/// The output select, 16 bits: what cable is plugged in.
pub const VISEL: u32 = VI + 0x6e;

/// The display configuration: the interface is on.
pub const DCR_ENABLE: u16 = 1 << 0;
/// The display configuration: the interface is reset.
pub const DCR_RESET: u16 = 1 << 1;
/// The display configuration: the picture is not interlaced.
pub const DCR_PROGRESSIVE: u16 = 1 << 2;
/// The display configuration: the shift of the video format, two bits: 0 NTSC, 1 PAL, 2 the
/// Brazilian PAL.
pub const DCR_FORMAT: u16 = 8;

/// A display interrupt: it has fired. A write with the bit clear acknowledges it.
pub const DI_STATUS: u32 = 1 << 31;
/// A display interrupt: it may fire.
pub const DI_ENABLE: u32 = 1 << 28;

/// A display interrupt register that fires at `line`, counted from one, and place `across` of
/// that line.
pub const fn display_interrupt(line: u32, across: u32) -> u32 {
    DI_ENABLE | (line & 0x3ff) << 16 | (across & 0x3ff)
}

/// A frame buffer register for the physical address `address`, a multiple of 32.
pub const fn frame_buffer(address: u32) -> u32 {
    0x1000_0000 | address >> 5
}

/// A video mode: the picture's size and every register of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    /// The pixels across the external frame buffer.
    pub width: u32,
    /// The lines of the external frame buffer: both fields.
    pub height: u32,
    /// The fields a second, in thousandths.
    pub refresh_mhz: u32,
    /// The registers from [`VTR`] on, in pairs of 32 bits. The two frame buffer registers are
    /// set by [`set_mode`].
    pub registers: [u32; 32],
}

/// NTSC, 640 by 480, interlaced: 240 lines a field.
pub const NTSC_480I: Mode = Mode {
    width: 640,
    height: 480,
    refresh_mhz: 59_940,
    registers: [
        0x0f06_0001,
        0x4769_01ad,
        0x02ea_5140,
        0x0003_0018,
        0x0002_0019,
        0x410c_410c,
        0x40ed_40ed,
        0,
        0,
        0,
        0,
        0,
        0x1107_01ae,
        0x1001_0001,
        0x0001_0001,
        0x0001_0001,
        0,
        0,
        0x2850_0100,
        0x1ae7_71f0,
        0x0db4_a574,
        0x00c1_188e,
        0xc4c0_cbe2,
        0xfcec_decf,
        0x1313_0f08,
        0x0008_0c0f,
        0x00ff_0000,
        0,
        0x0280_0000,
        0x0000_00ff,
        0x00ff_00ff,
        0x00ff_00ff,
    ],
};

/// The bytes of an external frame buffer of this mode.
pub const fn frame_bytes(mode: &Mode) -> u32 {
    mode.width * mode.height * 2
}

/// Writes a mode's registers, with the frame buffer at the physical address `address`: the top
/// field starts at its first line and the bottom field at its second.
pub fn set_mode(bus: &mut impl Bus, mode: &Mode, address: u32) {
    for (i, value) in mode.registers.iter().enumerate() {
        let register = VI + 4 * i as u32;
        match register {
            TFBL => bus.write32(register, frame_buffer(address)),
            BFBL => bus.write32(register, frame_buffer(address + 2 * mode.width)),
            // The beam's place is only read.
            DPV => {}
            _ => bus.write32(register, *value),
        }
    }
}

/// Acknowledges the display interrupts that have fired and says how many had.
pub fn take_retraces(bus: &mut impl Bus) -> u32 {
    let mut fired = 0;
    for n in 0..4 {
        let value = bus.read32(DI0 + 4 * n);
        if value & DI_STATUS != 0 {
            bus.write32(DI0 + 4 * n, value & !DI_STATUS);
            fired += 1;
        }
    }
    fired
}

/// One colour as luma and the two differences, each 8 bits: the studio range, 16 to 235 for
/// luma and 16 to 240 for the differences.
pub const fn luma_chroma(red: u8, green: u8, blue: u8) -> (u8, u8, u8) {
    let (r, g, b) = (red as i32, green as i32, blue as i32);
    let y = 16 + ((66 * r + 129 * g + 25 * b + 128) >> 8);
    let cb = 128 + ((-38 * r - 74 * g + 112 * b + 128) >> 8);
    let cr = 128 + ((112 * r - 94 * g - 18 * b + 128) >> 8);
    (y as u8, cb as u8, cr as u8)
}

/// Two pixels side by side as the four bytes of the external frame buffer: each pixel's own
/// luma, and the two differences averaged. A colour is red, green, blue.
pub const fn yuyv(left: [u8; 3], right: [u8; 3]) -> u32 {
    let (y0, cb0, cr0) = luma_chroma(left[0], left[1], left[2]);
    let (y1, cb1, cr1) = luma_chroma(right[0], right[1], right[2]);
    let (cb, cr) = ((cb0 as u32 + cb1 as u32).div_ceil(2), (cr0 as u32 + cr1 as u32).div_ceil(2));
    (y0 as u32) << 24 | cb << 16 | (y1 as u32) << 8 | cr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w32};

    #[test]
    fn the_registers_of_a_mode_pack_their_fields() {
        assert_eq!(frame_buffer(0x0010_0000), 0x1000_8000);
        assert_eq!(display_interrupt(263, 430), 0x1107_01ae);
        assert_eq!(NTSC_480I.registers[12], display_interrupt(263, 430));
        assert_eq!(NTSC_480I.registers[13], display_interrupt(1, 1));
        assert_eq!(NTSC_480I.registers[0] as u16 & DCR_ENABLE, 1);
        assert_eq!(NTSC_480I.registers[0] >> 20, 240, "the active lines of a field");
        assert_eq!(frame_bytes(&NTSC_480I), 614_400);
    }

    #[test]
    fn a_mode_is_written_with_the_two_fields_a_line_apart() {
        let mut bus = Fake::new();
        set_mode(&mut bus, &NTSC_480I, 0x0010_0000);
        let writes = bus.writes();
        assert_eq!(writes.len(), 31);
        assert_eq!(writes[0], w32(0x0c00_2000, 0x0f06_0001));
        assert_eq!(writes[7], w32(0x0c00_201c, 0x1000_8000));
        assert_eq!(writes[9], w32(0x0c00_2024, 0x1000_8028));
        assert_eq!(writes[11], w32(0x0c00_2030, 0x1107_01ae));
        assert_eq!(writes[30], w32(0x0c00_207c, 0x00ff_00ff));
        assert_eq!(bus.get16(HSW), 0x2850);
    }

    #[test]
    fn the_display_interrupts_that_fired_are_counted_and_acknowledged() {
        let mut bus = Fake::new();
        bus.set32(DI0, 0x9107_01ae);
        bus.set32(DI0 + 4, 0x1001_0001);
        assert_eq!(take_retraces(&mut bus), 1);
        assert!(bus.wrote(&[w32(0x0c00_2030, 0x1107_01ae)]));
        assert_eq!(take_retraces(&mut bus), 0);
    }

    #[test]
    fn colours_become_luma_and_two_differences() {
        assert_eq!(luma_chroma(0, 0, 0), (16, 128, 128));
        assert_eq!(luma_chroma(255, 255, 255), (235, 128, 128));
        assert_eq!(luma_chroma(255, 0, 0), (82, 90, 240));
        assert_eq!(luma_chroma(0, 255, 0), (144, 54, 34));
        assert_eq!(luma_chroma(0, 0, 255), (41, 240, 110));
        assert_eq!(yuyv([0, 0, 0], [255, 255, 255]), 0x1080_eb80);
        assert_eq!(yuyv([255, 0, 0], [0, 0, 255]), 0x52a5_29af);
    }
}
