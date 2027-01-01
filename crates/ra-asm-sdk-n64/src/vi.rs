//! The video interface. It reads a frame buffer out of RDRAM and makes the television's signal
//! from it. A program gives it the buffer's address and width, the shape of the signal (the
//! timing of one of the three television systems) and how the buffer is scaled onto the screen.
//!
//! The horizontal values count quarter pixels of the signal and the vertical ones count half
//! lines. The timings in [`NTSC`], [`PAL`] and [`MPAL`] are the usual ones for each system.

use crate::bus::Bus;
use crate::map::VI;

/// The control register: the buffer's pixel format and the filters.
pub const CONTROL: u32 = VI;
/// The frame buffer's address in RDRAM.
pub const ORIGIN: u32 = VI + 0x04;
/// The frame buffer's width in pixels.
pub const WIDTH: u32 = VI + 0x08;
/// The half line the interface raises its interrupt at.
pub const V_INTERRUPT: u32 = VI + 0x0c;
/// The half line the beam is on; any write lowers the interrupt.
pub const V_CURRENT: u32 = VI + 0x10;
/// The widths of the sync pulses and the place of the colour burst.
pub const BURST: u32 = VI + 0x14;
/// The half lines of a field.
pub const V_SYNC: u32 = VI + 0x18;
/// The length of a line, and the pattern of longer lines a PAL signal needs.
pub const H_SYNC: u32 = VI + 0x1c;
/// The two lengths a line takes under that pattern.
pub const H_SYNC_LEAP: u32 = VI + 0x20;
/// Where the picture starts and ends on a line.
pub const H_VIDEO: u32 = VI + 0x24;
/// Where the picture starts and ends in a field.
pub const V_VIDEO: u32 = VI + 0x28;
/// Where the colour burst starts and ends in a field.
pub const V_BURST: u32 = VI + 0x2c;
/// The horizontal scale: buffer pixels a screen pixel, with ten bits of fraction.
pub const X_SCALE: u32 = VI + 0x30;
/// The vertical scale: buffer lines a screen line, with ten bits of fraction.
pub const Y_SCALE: u32 = VI + 0x34;
/// The test address, for testing the chip.
pub const TEST_ADDRESS: u32 = VI + 0x38;
/// The staged data, for testing the chip.
pub const STAGED_DATA: u32 = VI + 0x3c;

/// The bits of an address the origin register keeps.
pub const ORIGIN_MASK: u32 = 0x00ff_ffff;
/// The bits of the width register.
pub const WIDTH_MASK: u32 = 0xfff;
/// The bits of a half-line register.
pub const LINE_MASK: u32 = 0x3ff;
/// One in a scale register: ten bits of fraction.
pub const SCALE_ONE: u32 = 0x400;
/// The half line the interrupt is usually asked at: the start of the vertical blank.
pub const DEFAULT_INTERRUPT_LINE: u32 = 2;
/// The buffer lines a field is scaled against, so a buffer of 240 or 480 lines steps by whole
/// lines.
pub const FIELD_LINES: u32 = 240;

flags! {
    /// The control register.
    Control: u32 {
        /// The pixel format: two bits, see [`Depth`].
        DEPTH = 0x3;
        /// Dithers the gamma-corrected colour.
        GAMMA_DITHER = 1 << 2;
        /// Corrects the colour for a television's gamma.
        GAMMA = 1 << 3;
        /// Removes the one-pixel notches antialiasing leaves.
        DIVOT = 1 << 4;
        /// Sends interlaced fields with a serrated sync.
        SERRATE = 1 << 6;
        /// The antialiasing mode: two bits, see [`Filter`].
        FILTER = 0x3 << 8;
        /// The pixel advance: four bits, three on a retail console.
        PIXEL_ADVANCE = 0xf << 12;
        /// Undoes the RDP's dither.
        DEDITHER = 1 << 16;
    }
}

/// The frame buffer's pixel format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// No picture: the signal is black, and no sync is sent.
    Blank = 0,
    /// 16 bits a pixel: five of red, green and blue, and one of coverage.
    Bits16 = 2,
    /// 32 bits a pixel: eight of red, green, blue and coverage.
    Bits32 = 3,
}

impl Depth {
    /// The bytes of one pixel.
    pub const fn bytes(self) -> u32 {
        match self {
            Self::Blank => 0,
            Self::Bits16 => 2,
            Self::Bits32 => 4,
        }
    }
}

/// How the interface filters the buffer on its way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Antialiases and resamples, and always fetches the extra lines.
    Full = 0,
    /// Antialiases and resamples, and fetches the extra lines when needed.
    Lazy = 1,
    /// Resamples only.
    Resample = 2,
    /// Neither: each pixel is repeated as it is.
    Off = 3,
}

impl Control {
    /// The control word for a format and a filter, with a retail console's pixel advance.
    pub const fn new(depth: Depth, filter: Filter) -> Self {
        Self(depth as u32 | ((filter as u32) << 8) | (3 << 12))
    }

    /// The pixel format this word asks for.
    pub const fn depth(self) -> Depth {
        match self.0 & Self::DEPTH.0 {
            2 => Depth::Bits16,
            3 => Depth::Bits32,
            _ => Depth::Blank,
        }
    }
}

/// The shape of a television system's signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// The video clock in cycles a second, which the audio interface divides too.
    pub clock: u32,
    /// Fields a second, rounded.
    pub fields: u32,
    /// Where the colour burst starts after the horizontal sync.
    pub burst_start: u32,
    /// The width of the vertical sync, in half lines.
    pub v_sync_width: u32,
    /// The width of the colour burst.
    pub burst_width: u32,
    /// The width of the horizontal sync.
    pub h_sync_width: u32,
    /// The half lines of a field when the signal is not interlaced; an interlaced one has one
    /// less.
    pub half_lines: u32,
    /// The length of a line, less one.
    pub line: u32,
    /// Which lines of five are the longer ones: five bits.
    pub leap_pattern: u32,
    /// The two line lengths the pattern picks from.
    pub leap: (u32, u32),
    /// The start and the end of the picture on a line.
    pub h_video: (u32, u32),
    /// The start and the end of the picture in a field.
    pub v_video: (u32, u32),
    /// The start and the end of the colour burst in a field.
    pub v_burst: (u32, u32),
}

/// The timing of an NTSC console.
pub const NTSC: Timing = Timing {
    clock: 48_681_812,
    fields: 60,
    burst_start: 62,
    v_sync_width: 5,
    burst_width: 34,
    h_sync_width: 57,
    half_lines: 525,
    line: 3093,
    leap_pattern: 0,
    leap: (3093, 3093),
    h_video: (108, 748),
    v_video: (37, 511),
    v_burst: (14, 516),
};

/// The timing of a PAL console.
pub const PAL: Timing = Timing {
    clock: 49_656_530,
    fields: 50,
    burst_start: 64,
    v_sync_width: 4,
    burst_width: 35,
    h_sync_width: 58,
    half_lines: 625,
    line: 3177,
    leap_pattern: 0b10101,
    leap: (3183, 3182),
    h_video: (128, 768),
    v_video: (95, 569),
    v_burst: (9, 619),
};

/// The timing of an MPAL console, the Brazilian system.
pub const MPAL: Timing = Timing {
    clock: 48_628_316,
    fields: 60,
    burst_start: 70,
    v_sync_width: 5,
    burst_width: 30,
    h_sync_width: 57,
    half_lines: 525,
    line: 3089,
    leap_pattern: 0b00100,
    leap: (3097, 3098),
    h_video: (108, 748),
    v_video: (37, 511),
    v_burst: (14, 516),
};

/// A start and an end in one register: the start in the upper half.
const fn pair(pair: (u32, u32)) -> u32 {
    ((pair.0 & 0x3ff) << 16) | (pair.1 & 0x3ff)
}

impl Timing {
    /// The burst register's word.
    pub const fn burst(&self) -> u32 {
        ((self.burst_start & 0x3ff) << 20)
            | ((self.v_sync_width & 0xf) << 16)
            | ((self.burst_width & 0xff) << 8)
            | (self.h_sync_width & 0xff)
    }

    /// The vertical sync register's word.
    pub const fn v_sync(&self, interlaced: bool) -> u32 {
        if interlaced { self.half_lines - 1 } else { self.half_lines }
    }

    /// The horizontal sync register's word.
    pub const fn h_sync(&self) -> u32 {
        ((self.leap_pattern & 0x1f) << 16) | (self.line & 0xfff)
    }

    /// The leap register's word.
    pub const fn h_sync_leap(&self) -> u32 {
        ((self.leap.0 & 0xfff) << 16) | (self.leap.1 & 0xfff)
    }

    /// The horizontal picture register's word.
    pub const fn h_video(&self) -> u32 {
        pair(self.h_video)
    }

    /// The vertical picture register's word.
    pub const fn v_video(&self) -> u32 {
        pair(self.v_video)
    }

    /// The vertical burst register's word.
    pub const fn v_burst(&self) -> u32 {
        pair(self.v_burst)
    }

    /// The horizontal scale that spreads `width` buffer pixels over the picture's width.
    pub const fn x_scale(&self, width: u32) -> u32 {
        width * SCALE_ONE / (self.h_video.1 - self.h_video.0)
    }

    /// The vertical scale for a buffer of `height` lines.
    pub const fn y_scale(&self, height: u32) -> u32 {
        height * SCALE_ONE / FIELD_LINES
    }
}

/// A video mode: a signal, a buffer's shape and the control word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    /// The television system's timing.
    pub timing: Timing,
    /// The buffer's width in pixels.
    pub width: u32,
    /// The buffer's height in lines.
    pub height: u32,
    /// The control word. Set [`Control::SERRATE`] in it for an interlaced signal.
    pub control: Control,
    /// The half line the interrupt comes at.
    pub interrupt_line: u32,
}

impl Mode {
    /// A mode that is not interlaced, resamples without antialiasing and interrupts at the
    /// vertical blank.
    pub const fn new(timing: Timing, width: u32, height: u32, depth: Depth) -> Self {
        Self { timing, width, height, control: Control::new(depth, Filter::Resample), interrupt_line: DEFAULT_INTERRUPT_LINE }
    }

    /// The same mode interlaced. The program then moves the origin by a line for the second
    /// field.
    #[must_use]
    pub const fn interlaced(mut self) -> Self {
        self.control = self.control.with(Control::SERRATE);
        self
    }

    /// The bytes of a frame buffer of this mode.
    pub const fn buffer_size(&self) -> u32 {
        self.width * self.height * self.control.depth().bytes()
    }
}

/// Sets a video mode and shows the buffer at `origin`, a physical address in RDRAM. The signal's
/// shape is written first and the control word last, so the picture starts on a signal that is
/// already right.
pub fn set_mode(bus: &mut impl Bus, mode: &Mode, origin: u32) {
    let timing = &mode.timing;
    bus.write(BURST, timing.burst());
    bus.write(V_SYNC, timing.v_sync(mode.control.contains(Control::SERRATE)));
    bus.write(H_SYNC, timing.h_sync());
    bus.write(H_SYNC_LEAP, timing.h_sync_leap());
    bus.write(H_VIDEO, timing.h_video());
    bus.write(V_VIDEO, timing.v_video());
    bus.write(V_BURST, timing.v_burst());
    bus.write(X_SCALE, timing.x_scale(mode.width));
    bus.write(Y_SCALE, timing.y_scale(mode.height));
    bus.write(WIDTH, mode.width & WIDTH_MASK);
    bus.write(ORIGIN, origin & ORIGIN_MASK);
    bus.write(V_INTERRUPT, mode.interrupt_line & LINE_MASK);
    bus.write(V_CURRENT, 0);
    bus.write(CONTROL, mode.control.0);
}

/// Shows the buffer at `origin` from the next field on.
pub fn show(bus: &mut impl Bus, origin: u32) {
    bus.write(ORIGIN, origin & ORIGIN_MASK);
}

/// Stops the picture: no format, so no signal.
pub fn blank(bus: &mut impl Bus) {
    bus.write(CONTROL, Depth::Blank as u32);
}

/// Lowers the interface's interrupt line.
pub fn acknowledge(bus: &mut impl Bus) {
    bus.write(V_CURRENT, 0);
}

/// The half line the beam is on.
pub fn line(bus: &mut impl Bus) -> u32 {
    bus.read(V_CURRENT) & LINE_MASK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn the_timings_pack_to_the_words_each_system_is_known_by() {
        assert_eq!(
            [NTSC.burst(), NTSC.v_sync(false), NTSC.h_sync(), NTSC.h_sync_leap(), NTSC.h_video(), NTSC.v_video(), NTSC.v_burst()],
            [0x03e5_2239, 0x20d, 0x0c15, 0x0c15_0c15, 0x006c_02ec, 0x0025_01ff, 0x000e_0204]
        );
        assert_eq!(
            [PAL.burst(), PAL.v_sync(false), PAL.h_sync(), PAL.h_sync_leap(), PAL.h_video(), PAL.v_video(), PAL.v_burst()],
            [0x0404_233a, 0x271, 0x0015_0c69, 0x0c6f_0c6e, 0x0080_0300, 0x005f_0239, 0x0009_026b]
        );
        assert_eq!(
            [MPAL.burst(), MPAL.v_sync(false), MPAL.h_sync(), MPAL.h_sync_leap(), MPAL.h_video(), MPAL.v_video(), MPAL.v_burst()],
            [0x0465_1e39, 0x20d, 0x0004_0c11, 0x0c19_0c1a, 0x006c_02ec, 0x0025_01ff, 0x000e_0204]
        );
        assert_eq!((NTSC.v_sync(true), PAL.v_sync(true)), (0x20c, 0x270));
    }

    #[test]
    fn a_control_word_holds_the_format_the_filter_and_the_pixel_advance() {
        let control = Control::new(Depth::Bits16, Filter::Resample);
        assert_eq!(control.0, 0x3202);
        assert_eq!(control.depth(), Depth::Bits16);
        assert_eq!(Control::new(Depth::Bits32, Filter::Full).with(Control::GAMMA).0, 0x300b);
    }

    #[test]
    fn a_mode_is_written_register_by_register_with_the_control_word_last() {
        let mut bus = Fake::new();
        let mode = Mode::new(NTSC, 320, 240, Depth::Bits16);
        assert_eq!(mode.buffer_size(), 320 * 240 * 2);
        set_mode(&mut bus, &mode, 0x0010_0000);
        assert!(bus.wrote(&[
            (0x0440_0014, 0x03e5_2239),
            (0x0440_0018, 0x20d),
            (0x0440_001c, 0x0c15),
            (0x0440_0020, 0x0c15_0c15),
            (0x0440_0024, 0x006c_02ec),
            (0x0440_0028, 0x0025_01ff),
            (0x0440_002c, 0x000e_0204),
            (0x0440_0030, 0x200),
            (0x0440_0034, 0x400),
            (0x0440_0008, 320),
            (0x0440_0004, 0x0010_0000),
            (0x0440_000c, 2),
            (0x0440_0010, 0),
            (0x0440_0000, 0x3202),
        ]));
    }

    #[test]
    fn an_interlaced_pal_mode_has_one_half_line_less_and_steps_two_lines() {
        let mut bus = Fake::new();
        let mode = Mode::new(PAL, 640, 480, Depth::Bits32).interlaced();
        set_mode(&mut bus, &mode, 0x0020_0000);
        let writes = |register: u32| bus.writes().find(|(at, _)| *at == register).map(|(_, value)| value);
        assert_eq!(writes(V_SYNC), Some(0x270));
        assert_eq!(writes(X_SCALE), Some(0x400));
        assert_eq!(writes(Y_SCALE), Some(0x800));
        assert_eq!(writes(CONTROL), Some(0x3243));
    }

    #[test]
    fn the_small_calls_touch_one_register_each() {
        let mut bus = Fake::new();
        show(&mut bus, 0x8030_0000);
        acknowledge(&mut bus);
        blank(&mut bus);
        assert!(bus.wrote(&[(ORIGIN, 0x0030_0000), (V_CURRENT, 0), (CONTROL, 0)]));
        bus.set(V_CURRENT, 0x1fe);
        assert_eq!(line(&mut bus), 0x1fe);
    }
}
