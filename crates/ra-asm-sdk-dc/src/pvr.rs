//! The video chip's core registers: the frame buffer the output reads and the one the renderer
//! writes, the sync generator, the video output, and the renderer's and the tile accelerator's
//! own. The words the tile accelerator is sent are in [`crate::ta`].
//!
//! The video modes are data: a [`Mode`] holds the picture's size and the sync generator's
//! numbers for a cable and a broadcast standard, and [`set_mode`] writes them.

use crate::bus::Bus;
use crate::map;

/// The chip's identity; it reads [`ID_VALUE`].
pub const ID: u32 = 0x005f_8000;
/// The chip's revision; it reads [`REVISION_VALUE`].
pub const REVISION: u32 = 0x005f_8004;
/// The resets of the tile accelerator, the renderer and the memory interface, a bit each.
pub const SOFTRESET: u32 = 0x005f_8008;
/// Any write starts a render.
pub const STARTRENDER: u32 = 0x005f_8014;
/// Where in video RAM the parameters of the render are.
pub const PARAM_BASE: u32 = 0x005f_8020;
/// Where in video RAM the region array of the render is.
pub const REGION_BASE: u32 = 0x005f_802c;
/// How spans are sorted.
pub const SPAN_SORT_CFG: u32 = 0x005f_8030;
/// The colour of the border around the picture.
pub const VO_BORDER_COL: u32 = 0x005f_8040;
/// The control of the frame buffer the output reads.
pub const FB_R_CTRL: u32 = 0x005f_8044;
/// The control of the frame buffer the renderer writes.
pub const FB_W_CTRL: u32 = 0x005f_8048;
/// The length of a line the renderer writes, in units of 8 bytes.
pub const FB_W_LINESTRIDE: u32 = 0x005f_804c;
/// Where in video RAM the output reads the first field from.
pub const FB_R_SOF1: u32 = 0x005f_8050;
/// Where in video RAM the output reads the second field from.
pub const FB_R_SOF2: u32 = 0x005f_8054;
/// The size of the frame buffer the output reads.
pub const FB_R_SIZE: u32 = 0x005f_805c;
/// Where in video RAM the renderer writes the first field.
pub const FB_W_SOF1: u32 = 0x005f_8060;
/// Where in video RAM the renderer writes the second field.
pub const FB_W_SOF2: u32 = 0x005f_8064;
/// The first and last column the renderer writes.
pub const FB_X_CLIP: u32 = 0x005f_8068;
/// The first and last row the renderer writes.
pub const FB_Y_CLIP: u32 = 0x005f_806c;
/// The strength of a modifier volume's shadow.
pub const FPU_SHAD_SCALE: u32 = 0x005f_8074;
/// The size under which a polygon is culled, a float.
pub const FPU_CULL_VAL: u32 = 0x005f_8078;
/// How the renderer reads its parameters.
pub const FPU_PARAM_CFG: u32 = 0x005f_807c;
/// Where within a pixel it is sampled.
pub const HALF_OFFSET: u32 = 0x005f_8080;
/// The limit of the perspective comparison, a float.
pub const FPU_PERP_VAL: u32 = 0x005f_8084;
/// The depth of the background plane, a float.
pub const ISP_BACKGND_D: u32 = 0x005f_8088;
/// Where the background plane's parameters are.
pub const ISP_BACKGND_T: u32 = 0x005f_808c;
/// The depth stage's cache and sorting.
pub const ISP_FEED_CFG: u32 = 0x005f_8098;
/// The colour of the fog from the table.
pub const FOG_COL_RAM: u32 = 0x005f_80b0;
/// The colour of the fog from a vertex.
pub const FOG_COL_VERT: u32 = 0x005f_80b4;
/// The scale of the fog's depth.
pub const FOG_DENSITY: u32 = 0x005f_80b8;
/// The highest colour a pixel is clamped to.
pub const FOG_CLAMP_MAX: u32 = 0x005f_80bc;
/// The lowest colour a pixel is clamped to.
pub const FOG_CLAMP_MIN: u32 = 0x005f_80c0;
/// The line and the place in a line the two blank interrupts are raised at.
pub const SPG_HBLANK_INT: u32 = 0x005f_80c8;
/// The lines the blank's two interrupts are raised at.
pub const SPG_VBLANK_INT: u32 = 0x005f_80cc;
/// The sync generator's control.
pub const SPG_CONTROL: u32 = 0x005f_80d0;
/// Where in a line its blank starts and ends.
pub const SPG_HBLANK: u32 = 0x005f_80d4;
/// The counts of a line and of a field, each less one.
pub const SPG_LOAD: u32 = 0x005f_80d8;
/// The lines the blank starts and ends at.
pub const SPG_VBLANK: u32 = 0x005f_80dc;
/// The widths of the sync pulses.
pub const SPG_WIDTH: u32 = 0x005f_80e0;
/// The control of texture reading.
pub const TEXT_CONTROL: u32 = 0x005f_80e4;
/// The video output's control.
pub const VO_CONTROL: u32 = 0x005f_80e8;
/// The column the picture starts at.
pub const VO_STARTX: u32 = 0x005f_80ec;
/// The line the picture starts at, for each field.
pub const VO_STARTY: u32 = 0x005f_80f0;
/// The scaler between the renderer and the frame buffer.
pub const SCALER_CTL: u32 = 0x005f_80f4;
/// The format of the palette's entries.
pub const PAL_RAM_CTRL: u32 = 0x005f_8108;
/// Where the beam is; read only.
pub const SPG_STATUS: u32 = 0x005f_810c;
/// The alpha under which a punch-through pixel is not drawn.
pub const PT_ALPHA_REF: u32 = 0x005f_811c;
/// The tile accelerator: where in video RAM its object lists start.
pub const TA_OL_BASE: u32 = 0x005f_8124;
/// The tile accelerator: where in video RAM its parameters start.
pub const TA_ISP_BASE: u32 = 0x005f_8128;
/// The tile accelerator: where its object lists must end.
pub const TA_OL_LIMIT: u32 = 0x005f_812c;
/// The tile accelerator: where its parameters must end.
pub const TA_ISP_LIMIT: u32 = 0x005f_8130;
/// The tile accelerator: where the next block of an object list will be; read only.
pub const TA_NEXT_OPB: u32 = 0x005f_8134;
/// The tile accelerator: where the next parameter will be; read only.
pub const TA_ITP_CURRENT: u32 = 0x005f_8138;
/// The tile accelerator: the count of tiles across and down, each less one.
pub const TA_GLOB_TILE_CLIP: u32 = 0x005f_813c;
/// The tile accelerator: the size of a block of each of the five object lists.
pub const TA_ALLOC_CTRL: u32 = 0x005f_8140;
/// The tile accelerator: a one in the top bit takes the registers above and starts new lists.
pub const TA_LIST_INIT: u32 = 0x005f_8144;
/// The tile accelerator: where the YUV converter writes its texture.
pub const TA_YUV_TEX_BASE: u32 = 0x005f_8148;
/// The tile accelerator: the YUV converter's size and format.
pub const TA_YUV_TEX_CTRL: u32 = 0x005f_814c;
/// The tile accelerator: the macroblocks the YUV converter has done; read only.
pub const TA_YUV_TEX_CNT: u32 = 0x005f_8150;
/// The tile accelerator: a one in the top bit goes on with the lists as they are.
pub const TA_LIST_CONT: u32 = 0x005f_8160;
/// The tile accelerator: where the blocks after each tile's first are given out from.
pub const TA_NEXT_OPB_INIT: u32 = 0x005f_8164;
/// The fog table, 128 words.
pub const FOG_TABLE: u32 = 0x005f_8200;
/// The palette, 1024 words.
pub const PALETTE_RAM: u32 = 0x005f_9000;

/// What [`ID`] reads.
pub const ID_VALUE: u32 = 0x17fd_11db;
/// What [`REVISION`] reads on the console's chip.
pub const REVISION_VALUE: u32 = 0x11;

/// `SOFTRESET`: the tile accelerator.
pub const SOFTRESET_TA: u32 = 1 << 0;
/// `SOFTRESET`: the renderer.
pub const SOFTRESET_RENDERER: u32 = 1 << 1;
/// `SOFTRESET`: the interface to video RAM.
pub const SOFTRESET_MEMORY: u32 = 1 << 2;

/// `FB_R_CTRL`: the output shows the frame buffer.
pub const FB_R_ENABLE: u32 = 1 << 0;
/// `FB_R_CTRL`: every line is shown twice.
pub const FB_R_LINE_DOUBLE: u32 = 1 << 1;
/// `FB_R_CTRL`: the shift of the pixel's format, two bits: a [`Depth`].
pub const FB_R_DEPTH: u32 = 2;
/// `FB_R_CTRL`: the pixel clock is not halved, as a VGA picture needs.
pub const FB_R_FULL_CLOCK: u32 = 1 << 23;

/// `SPG_CONTROL`: the two fields are interlaced.
pub const SPG_INTERLACE: u32 = 1 << 4;
/// `SPG_CONTROL`: the sync is NTSC's.
pub const SPG_NTSC: u32 = 1 << 6;
/// `SPG_CONTROL`: the sync is PAL's.
pub const SPG_PAL: u32 = 1 << 7;
/// `SPG_CONTROL`: the chip makes the sync itself and sends it out.
pub const SPG_SYNC_OUT: u32 = 1 << 8;

/// `SPG_STATUS`: the bits of the line the beam is on.
pub const SPG_STATUS_LINE: u32 = 0x3ff;
/// `SPG_STATUS`: the field being shown.
pub const SPG_STATUS_FIELD: u32 = 1 << 10;
/// `SPG_STATUS`: the beam is outside the picture.
pub const SPG_STATUS_BLANK: u32 = 1 << 11;
/// `SPG_STATUS`: the beam is in a line's blank.
pub const SPG_STATUS_HBLANK: u32 = 1 << 12;
/// `SPG_STATUS`: the beam is in the blank between fields.
pub const SPG_STATUS_VBLANK: u32 = 1 << 13;

/// `VO_CONTROL`: the picture is blanked.
pub const VO_BLANK: u32 = 1 << 3;
/// `VO_CONTROL`: every pixel is shown twice across.
pub const VO_PIXEL_DOUBLE: u32 = 1 << 8;
/// `VO_CONTROL`: the shift of the pixel clock's delay, six bits.
pub const VO_CLOCK_DELAY: u32 = 16;
/// The pixel clock's delay the output is run with.
pub const VO_CLOCK_DELAY_USUAL: u32 = 0x16;

/// `FB_W_CTRL`: the pixel is dithered down to its format.
pub const FB_W_DITHER: u32 = 1 << 3;

/// The format of a pixel of the frame buffer the output reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// 16 bits: five of red, green and blue.
    Rgb555 = 0,
    /// 16 bits: five of red, six of green, five of blue.
    Rgb565 = 1,
    /// 24 bits.
    Rgb888 = 2,
    /// 32 bits, the top byte unused.
    Xrgb8888 = 3,
}

impl Depth {
    /// The bytes of a pixel.
    pub const fn bytes(self) -> u32 {
        match self {
            Self::Rgb555 | Self::Rgb565 => 2,
            Self::Rgb888 => 3,
            Self::Xrgb8888 => 4,
        }
    }

    /// The number the renderer's `FB_W_CTRL` has for the same format.
    pub const fn written(self) -> u32 {
        match self {
            Self::Rgb555 => 0,
            Self::Rgb565 => 1,
            Self::Rgb888 => 4,
            Self::Xrgb8888 => 5,
        }
    }
}

/// The signal the picture is sent as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standard {
    /// A VGA monitor: 31 kHz, not interlaced.
    Vga,
    /// NTSC: 525 lines, 60 fields a second.
    Ntsc,
    /// PAL: 625 lines, 50 fields a second.
    Pal,
}

/// A video mode: the picture's size and the sync generator's numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    /// The signal.
    pub standard: Standard,
    /// The picture's width in pixels.
    pub width: u32,
    /// The picture's height in lines, both fields together.
    pub height: u32,
    /// Whether the picture is sent as two fields.
    pub interlaced: bool,
    /// The pixel clocks in a line, less one.
    pub line_count: u32,
    /// The lines in a frame, less one.
    pub frame_count: u32,
    /// Where in a line its blank starts and where it ends.
    pub hblank: (u32, u32),
    /// The lines the blank starts and ends at.
    pub vblank: (u32, u32),
    /// The sync widths: the line's, the field's, the broad pulse's and the equalizing pulse's.
    pub sync_widths: (u32, u32, u32, u32),
    /// The column the picture starts at.
    pub start_x: u32,
    /// The line the picture starts at, in the first field and in the second.
    pub start_y: (u32, u32),
    /// The lines the blank's interrupts are raised at: into it and out of it.
    pub blank_interrupts: (u32, u32),
}

/// 640 by 480 on a VGA monitor, 60 frames a second.
pub const VGA_640X480: Mode = Mode {
    standard: Standard::Vga,
    width: 640,
    height: 480,
    interlaced: false,
    line_count: 857,
    frame_count: 524,
    hblank: (837, 126),
    vblank: (520, 40),
    sync_widths: (63, 3, 793, 15),
    start_x: 168,
    start_y: (40, 40),
    blank_interrupts: (520, 21),
};

/// 640 by 480 in two fields on an NTSC television.
pub const NTSC_640X480I: Mode = Mode {
    standard: Standard::Ntsc,
    width: 640,
    height: 480,
    interlaced: true,
    line_count: 857,
    frame_count: 524,
    hblank: (837, 126),
    vblank: (516, 36),
    sync_widths: (63, 6, 364, 31),
    start_x: 164,
    start_y: (18, 17),
    blank_interrupts: (260, 21),
};

/// 640 by 480 in two fields on a PAL television, 50 fields a second.
pub const PAL_640X480I: Mode = Mode {
    standard: Standard::Pal,
    width: 640,
    height: 480,
    interlaced: true,
    line_count: 863,
    frame_count: 624,
    hblank: (843, 141),
    vblank: (620, 44),
    sync_widths: (63, 5, 799, 31),
    start_x: 174,
    start_y: (45, 44),
    blank_interrupts: (310, 21),
};

/// Two ten-bit numbers in one word, the second in the upper half.
const fn pair(low: u32, high: u32) -> u32 {
    (low & 0x3ff) | ((high & 0x3ff) << 16)
}

impl Mode {
    /// The bytes of one line of the frame buffer.
    pub const fn row_bytes(&self, depth: Depth) -> u32 {
        self.width * depth.bytes()
    }

    /// The bytes of the whole frame buffer.
    pub const fn frame_bytes(&self, depth: Depth) -> u32 {
        self.row_bytes(depth) * self.height
    }

    /// `FB_R_SIZE`: the words of a line less one, the lines of a field less one, and the words
    /// from a line's end to the next line of the same field, plus one.
    pub const fn fb_r_size(&self, depth: Depth) -> u32 {
        let words = self.row_bytes(depth) / 4;
        let (lines, skip) = if self.interlaced { (self.height / 2, words) } else { (self.height, 0) };
        (words - 1) | ((lines - 1) << 10) | ((skip + 1) << 20)
    }

    /// `FB_R_CTRL` with the output on.
    pub const fn fb_r_ctrl(&self, depth: Depth) -> u32 {
        let clock = if matches!(self.standard, Standard::Vga) { FB_R_FULL_CLOCK } else { 0 };
        FB_R_ENABLE | ((depth as u32) << FB_R_DEPTH) | clock
    }

    /// `SPG_CONTROL`.
    pub const fn spg_control(&self) -> u32 {
        let standard = match self.standard {
            Standard::Vga => 0,
            Standard::Ntsc => SPG_NTSC,
            Standard::Pal => SPG_PAL,
        };
        SPG_SYNC_OUT | standard | if self.interlaced { SPG_INTERLACE } else { 0 }
    }

    /// `SPG_LOAD`.
    pub const fn spg_load(&self) -> u32 {
        pair(self.line_count, self.frame_count)
    }

    /// `SPG_HBLANK`.
    pub const fn spg_hblank(&self) -> u32 {
        pair(self.hblank.0, self.hblank.1)
    }

    /// `SPG_VBLANK`.
    pub const fn spg_vblank(&self) -> u32 {
        pair(self.vblank.0, self.vblank.1)
    }

    /// `SPG_WIDTH`.
    pub const fn spg_width(&self) -> u32 {
        let (line, field, broad, equalizing) = self.sync_widths;
        (line & 0x7f) | ((field & 0xf) << 8) | ((broad & 0x3ff) << 12) | ((equalizing & 0x3ff) << 22)
    }

    /// `SPG_VBLANK_INT`.
    pub const fn spg_vblank_int(&self) -> u32 {
        pair(self.blank_interrupts.0, self.blank_interrupts.1)
    }

    /// `VO_STARTY`.
    pub const fn vo_starty(&self) -> u32 {
        pair(self.start_y.0, self.start_y.1)
    }

    /// Where the second field's first line is, for a frame buffer at `offset` of video RAM: one
    /// line on when the picture is interlaced, the same place when it is not.
    pub const fn second_field(&self, depth: Depth, offset: u32) -> u32 {
        if self.interlaced { offset + self.row_bytes(depth) } else { offset }
    }
}

/// Sets the sync generator and the output for `mode` and turns the output on at `depth`. The
/// frame buffer is whatever [`set_framebuffer`] said.
pub fn set_mode(bus: &mut impl Bus, mode: &Mode, depth: Depth) {
    bus.write32(SPG_LOAD, mode.spg_load());
    bus.write32(SPG_HBLANK, mode.spg_hblank());
    bus.write32(SPG_VBLANK, mode.spg_vblank());
    bus.write32(SPG_WIDTH, mode.spg_width());
    bus.write32(SPG_CONTROL, mode.spg_control());
    bus.write32(SPG_VBLANK_INT, mode.spg_vblank_int());
    bus.write32(VO_STARTX, mode.start_x);
    bus.write32(VO_STARTY, mode.vo_starty());
    bus.write32(VO_CONTROL, VO_CLOCK_DELAY_USUAL << VO_CLOCK_DELAY);
    bus.write32(FB_R_SIZE, mode.fb_r_size(depth));
    bus.write32(FB_R_CTRL, mode.fb_r_ctrl(depth));
}

/// Shows the frame buffer at `offset` of video RAM.
pub fn set_framebuffer(bus: &mut impl Bus, mode: &Mode, depth: Depth, offset: u32) {
    bus.write32(FB_R_SOF1, offset);
    bus.write32(FB_R_SOF2, mode.second_field(depth, offset));
}

/// Sets the border's colour: eight bits each of red, green and blue.
pub fn set_border(bus: &mut impl Bus, rgb: u32) {
    bus.write32(VO_BORDER_COL, rgb & 0x00ff_ffff);
}

/// Blanks the picture or shows it again.
pub fn blank(bus: &mut impl Bus, on: bool) {
    let control = bus.read32(VO_CONTROL);
    bus.write32(VO_CONTROL, if on { control | VO_BLANK } else { control & !VO_BLANK });
}

/// Whether the beam is in the blank between fields.
pub fn in_vblank(bus: &mut impl Bus) -> bool {
    bus.read32(SPG_STATUS) & SPG_STATUS_VBLANK != 0
}

/// The address a program writes the pixel at byte `offset` of video RAM's frame buffer view.
pub const fn framebuffer_address(offset: u32) -> u32 {
    map::p2(map::VRAM_32 + (offset & (map::VRAM_SIZE - 1)))
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::bus::{Access, FakeBus};
    use crate::repo;

    #[test]
    fn the_registers_agree_with_the_machine() {
        let platform = repo::PLATFORM;
        for (name, ours) in [
            ("PVR_ID", ID),
            ("PVR_REVISION", REVISION),
            ("STARTRENDER", STARTRENDER),
            ("FB_R_CTRL", FB_R_CTRL),
            ("FB_R_SOF1", FB_R_SOF1),
            ("FB_R_SOF2", FB_R_SOF2),
            ("FB_R_SIZE", FB_R_SIZE),
            ("SPG_VBLANK_INT", SPG_VBLANK_INT),
            ("SPG_CONTROL", SPG_CONTROL),
            ("SPG_LOAD", SPG_LOAD),
            ("SPG_STATUS", SPG_STATUS),
        ] {
            assert_eq!(repo::constant(platform, name), u64::from(ours), "{name}");
        }
        assert!(platform.contains("PVR_ID => 0x17fd_11db"));
        assert!(platform.contains("PVR_REVISION => 0x11"));
        assert_eq!((ID_VALUE, REVISION_VALUE), (0x17fd_11db, 0x11));
    }

    #[test]
    fn the_fields_agree_with_how_the_machine_reads_them() {
        let platform = repo::PLATFORM;
        // The enable bit, the format's two bits and their order, the interlace bit, the blank's.
        assert!(platform.contains("if control & 1 == 0"));
        assert!(platform.contains("[Format::RGB555, Format::RGB565, Format::RGB888, Format::XRGB8888][((control >> 2) & 3) as usize]"));
        assert_eq!((FB_R_ENABLE, FB_R_DEPTH), (1, 2));
        assert_eq!([Depth::Rgb555 as u32, Depth::Rgb565 as u32, Depth::Rgb888 as u32, Depth::Xrgb8888 as u32], [0, 1, 2, 3]);
        assert!(platform.contains("self.kept(SPG_CONTROL) & 0x10 == 0"));
        assert_eq!(SPG_INTERLACE, 0x10);
        assert!(platform.contains("<< 13)"));
        assert_eq!(SPG_STATUS_VBLANK, 1 << 13);
        // The frame buffer of the machine's own test: 640 by 480 at 565, not interlaced.
        assert!(platform.contains("FB_R_SIZE, 32, (1 << 20) + (479 << 10) + 319"));
        assert_eq!(VGA_640X480.fb_r_size(Depth::Rgb565), (1 << 20) + (479 << 10) + 319);
        assert!(platform.contains("FB_R_CTRL, 32, 0b0101"));
        assert_eq!(VGA_640X480.fb_r_ctrl(Depth::Rgb565) & 0xff, 0b0101);
    }

    /// The machine's reading of `FB_R_SIZE`: the bytes of a row, the lines, the bytes skipped.
    fn machine_size(size: u32) -> (u32, u32, u32) {
        (((size & 0x3ff) + 1) * 4, ((size >> 10) & 0x3ff) + 1, ((size >> 20) & 0x3ff).saturating_sub(1) * 4)
    }

    #[test]
    fn an_interlaced_frame_buffer_is_two_fields_a_line_apart() {
        assert!(
            repo::PLATFORM.contains("(((size & 0x3ff) + 1) * 4, ((size >> 10) & 0x3ff) + 1, ((size >> 20) & 0x3ff).saturating_sub(1) * 4)")
        );
        assert_eq!(machine_size(NTSC_640X480I.fb_r_size(Depth::Rgb565)), (1280, 240, 1280));
        assert_eq!(machine_size(VGA_640X480.fb_r_size(Depth::Xrgb8888)), (2560, 480, 0));
        assert_eq!(NTSC_640X480I.second_field(Depth::Rgb565, 0x1000), 0x1000 + 1280);
        assert_eq!(VGA_640X480.second_field(Depth::Rgb565, 0x1000), 0x1000);
        assert_eq!(PAL_640X480I.frame_bytes(Depth::Rgb565), 640 * 480 * 2);
    }

    #[test]
    fn the_modes_are_the_words_their_numbers_make() {
        let vga = &VGA_640X480;
        assert_eq!((vga.spg_load(), vga.spg_hblank(), vga.spg_vblank()), (0x020c_0359, 0x007e_0345, 0x0028_0208));
        assert_eq!((vga.spg_width(), vga.spg_control(), vga.vo_starty()), (0x03f1_933f, 0x100, 0x0028_0028));
        let ntsc = &NTSC_640X480I;
        assert_eq!((ntsc.spg_load(), ntsc.spg_vblank(), ntsc.spg_width()), (0x020c_0359, 0x0024_0204, 0x07d6_c63f));
        assert_eq!((ntsc.spg_control(), ntsc.vo_starty(), ntsc.spg_vblank_int()), (0x150, 0x0011_0012, 0x0015_0104));
        let pal = &PAL_640X480I;
        assert_eq!((pal.spg_load(), pal.spg_hblank(), pal.spg_vblank()), (0x0270_035f, 0x008d_034b, 0x002c_026c));
        assert_eq!((pal.spg_control(), pal.vo_starty()), (0x190, 0x002c_002d));
        // The machine counts a frame's lines from the same field of the load register.
        assert!(repo::PLATFORM.contains("(self.kept(SPG_LOAD) >> 16) & 0x3ff"));
        assert_eq!(((ntsc.spg_load() >> 16) & 0x3ff) + 1, 525);
        assert_eq!(((pal.spg_load() >> 16) & 0x3ff) + 1, 625);
    }

    #[test]
    fn a_mode_and_a_frame_buffer_are_these_writes() {
        let mut bus = FakeBus::new();
        set_framebuffer(&mut bus, &VGA_640X480, Depth::Rgb565, 0);
        set_mode(&mut bus, &VGA_640X480, Depth::Rgb565);
        set_border(&mut bus, 0xff00_0080);
        assert_eq!(
            bus.writes().collect::<Vec<_>>(),
            [
                Access::write32(0x005f_8050, 0),
                Access::write32(0x005f_8054, 0),
                Access::write32(0x005f_80d8, 0x020c_0359),
                Access::write32(0x005f_80d4, 0x007e_0345),
                Access::write32(0x005f_80dc, 0x0028_0208),
                Access::write32(0x005f_80e0, 0x03f1_933f),
                Access::write32(0x005f_80d0, 0x0000_0100),
                Access::write32(0x005f_80cc, 0x0015_0208),
                Access::write32(0x005f_80ec, 168),
                Access::write32(0x005f_80f0, 0x0028_0028),
                Access::write32(0x005f_80e8, 0x0016_0000),
                Access::write32(0x005f_805c, 0x0017_7d3f),
                Access::write32(0x005f_8044, 0x0080_0005),
                Access::write32(0x005f_8040, 0x0000_0080),
            ]
        );
    }

    #[test]
    fn the_picture_is_blanked_and_the_beam_read() {
        let mut bus = FakeBus::new();
        bus.set(VO_CONTROL, 0x0016_0000);
        blank(&mut bus, true);
        assert_eq!(bus.get(VO_CONTROL), 0x0016_0008);
        blank(&mut bus, false);
        assert_eq!(bus.get(VO_CONTROL), 0x0016_0000);
        assert!(!in_vblank(&mut bus));
        bus.set(SPG_STATUS, 0x2000 | 0x1f4);
        assert!(in_vblank(&mut bus));
        assert_eq!(framebuffer_address(0x0080_0010), 0xa500_0010);
    }
}
