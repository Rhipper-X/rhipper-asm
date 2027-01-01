//! The Graphics Synthesizer's registers and the values that go in them.
//!
//! The privileged registers are at addresses of their own and say what the television shows; a
//! program writes them 64 bits at a time and can read only the status. The general registers are
//! reached through the GIF's packets and do the drawing: a vertex written to `XYZ2` draws the
//! primitive `PRIM` names once enough of them are there.
//!
//! The chip has four megabytes of memory of its own. A buffer's place in it is counted in pages
//! of 8192 bytes for a frame or depth buffer and in blocks of 256 bytes for a texture or a
//! transfer; its width is counted in units of 64 pixels.

use crate::bus::Bus;
use crate::map;

/// The bytes of the chip's own memory.
pub const MEMORY: u32 = 4 << 20;
/// The bytes of a page, the unit of a frame or depth buffer's place.
pub const PAGE: u32 = 8192;
/// The bytes of a block, the unit of a texture's or a transfer's place.
pub const BLOCK: u32 = 256;

/// The privileged registers, by their offset from [`map::GS`]. The machine of this repository
/// acts on `PMODE`, `SMODE2`, the two `DISPFB` and `DISPLAY`, `BGCOLOR`, `CSR` and `IMR`; the
/// others are unchecked.
pub mod privileged {
    /// Which read circuits are on and how they are mixed.
    pub const PMODE: u32 = 0x00;
    /// The video timing, which the kernel's `SetGsCrt` sets.
    pub const SMODE1: u32 = 0x10;
    /// Interlace, and whether a frame or a field is read.
    pub const SMODE2: u32 = 0x20;
    /// The memory's refresh.
    pub const SRFSH: u32 = 0x30;
    /// Horizontal timing.
    pub const SYNCH1: u32 = 0x40;
    /// Horizontal timing.
    pub const SYNCH2: u32 = 0x50;
    /// Vertical timing.
    pub const SYNCV: u32 = 0x60;
    /// The buffer the first read circuit reads.
    pub const DISPFB1: u32 = 0x70;
    /// The first read circuit's place and size on the screen.
    pub const DISPLAY1: u32 = 0x80;
    /// The buffer the second read circuit reads.
    pub const DISPFB2: u32 = 0x90;
    /// The second read circuit's place and size on the screen.
    pub const DISPLAY2: u32 = 0xa0;
    /// The feedback write's buffer.
    pub const EXTBUF: u32 = 0xb0;
    /// The feedback write's data.
    pub const EXTDATA: u32 = 0xc0;
    /// The feedback write's switch.
    pub const EXTWRITE: u32 = 0xd0;
    /// The colour behind the read circuits.
    pub const BGCOLOR: u32 = 0xe0;
    /// The status.
    pub const CSR: u32 = 0x1000;
    /// The interrupts' mask.
    pub const IMR: u32 = 0x1010;
    /// The direction of the FIFO.
    pub const BUSDIR: u32 = 0x1040;
    /// The ids the `SIGNAL` and `LABEL` registers left.
    pub const SIGLBLID: u32 = 0x1080;
}

/// The bits of the status register. A one written to one of the five events clears it.
pub mod csr {
    /// A `SIGNAL` register was written.
    pub const SIGNAL: u64 = 1 << 0;
    /// A `FINISH` register was written.
    pub const FINISH: u64 = 1 << 1;
    /// A horizontal blank. Unchecked.
    pub const HSINT: u64 = 1 << 2;
    /// A vertical blank.
    pub const VSINT: u64 = 1 << 3;
    /// A feedback write ended. Unchecked.
    pub const EDWINT: u64 = 1 << 4;
    /// Written: drops what is being drawn. Unchecked.
    pub const FLUSH: u64 = 1 << 8;
    /// Written: resets the chip.
    pub const RESET: u64 = 1 << 9;
    /// The field shown: it turns over at each vertical blank.
    pub const FIELD: u64 = 1 << 13;
    /// The five events.
    pub const EVENTS: u64 = 0x1f;
}

/// The bits of the interrupts' mask: a one keeps the event of the same place in the status from
/// interrupting.
pub mod imr {
    /// The mask of [`super::csr::SIGNAL`]; the other four follow it.
    pub const SIGNAL: u64 = 1 << 8;
    /// The mask of [`super::csr::FINISH`].
    pub const FINISH: u64 = 1 << 9;
    /// The mask of [`super::csr::HSINT`].
    pub const HSINT: u64 = 1 << 10;
    /// The mask of [`super::csr::VSINT`].
    pub const VSINT: u64 = 1 << 11;
    /// The mask of [`super::csr::EDWINT`].
    pub const EDWINT: u64 = 1 << 12;
    /// Every mask, with the two bits above them that a program also sets.
    pub const ALL: u64 = 0x7f00;
}

/// The general registers, by their address in a GIF packet. The second of a pair for the two
/// drawing contexts is the one after the first.
pub mod reg {
    /// The primitive and its attributes.
    pub const PRIM: u8 = 0x00;
    /// The vertex's colour and `Q`.
    pub const RGBAQ: u8 = 0x01;
    /// The vertex's texture coordinates as floats.
    pub const ST: u8 = 0x02;
    /// The vertex's texture coordinates as texels.
    pub const UV: u8 = 0x03;
    /// A vertex with fog, which draws.
    pub const XYZF2: u8 = 0x04;
    /// A vertex, which draws.
    pub const XYZ2: u8 = 0x05;
    /// The texture, first context.
    pub const TEX0_1: u8 = 0x06;
    /// The texture, second context.
    pub const TEX0_2: u8 = 0x07;
    /// The texture's wrapping, first context.
    pub const CLAMP_1: u8 = 0x08;
    /// The texture's wrapping, second context.
    pub const CLAMP_2: u8 = 0x09;
    /// The vertex's fog.
    pub const FOG: u8 = 0x0a;
    /// A vertex with fog, which does not draw.
    pub const XYZF3: u8 = 0x0c;
    /// A vertex, which does not draw.
    pub const XYZ3: u8 = 0x0d;
    /// In a tag's list: the entry's data names the register itself.
    pub const A_D: u8 = 0x0e;
    /// In a tag's list: nothing.
    pub const NOP: u8 = 0x0f;
    /// The texture's filtering, first context.
    pub const TEX1_1: u8 = 0x14;
    /// The texture's filtering, second context.
    pub const TEX1_2: u8 = 0x15;
    /// The texture's format and lookup table alone, first context.
    pub const TEX2_1: u8 = 0x16;
    /// The texture's format and lookup table alone, second context.
    pub const TEX2_2: u8 = 0x17;
    /// What is taken from a vertex's place, first context.
    pub const XYOFFSET_1: u8 = 0x18;
    /// What is taken from a vertex's place, second context.
    pub const XYOFFSET_2: u8 = 0x19;
    /// Whether the attributes are `PRIM`'s or `PRMODE`'s.
    pub const PRMODECONT: u8 = 0x1a;
    /// The attributes, when `PRMODECONT` says so.
    pub const PRMODE: u8 = 0x1b;
    /// Where a lookup table is in a buffer.
    pub const TEXCLUT: u8 = 0x1c;
    /// The mask of the lines drawn. Unchecked.
    pub const SCANMSK: u8 = 0x22;
    /// The first three levels of a mipmap, first context. Unchecked.
    pub const MIPTBP1_1: u8 = 0x34;
    /// The first three levels of a mipmap, second context. Unchecked.
    pub const MIPTBP1_2: u8 = 0x35;
    /// The last three levels of a mipmap, first context. Unchecked.
    pub const MIPTBP2_1: u8 = 0x36;
    /// The last three levels of a mipmap, second context. Unchecked.
    pub const MIPTBP2_2: u8 = 0x37;
    /// The alpha of a texture that has none of its own.
    pub const TEXA: u8 = 0x3b;
    /// The fog's colour.
    pub const FOGCOL: u8 = 0x3d;
    /// Waits for the textures written to be readable. Unchecked.
    pub const TEXFLUSH: u8 = 0x3f;
    /// The scissor, first context.
    pub const SCISSOR_1: u8 = 0x40;
    /// The scissor, second context.
    pub const SCISSOR_2: u8 = 0x41;
    /// The blend, first context.
    pub const ALPHA_1: u8 = 0x42;
    /// The blend, second context.
    pub const ALPHA_2: u8 = 0x43;
    /// The dither matrix. Unchecked.
    pub const DIMX: u8 = 0x44;
    /// Whether colours are dithered. Unchecked.
    pub const DTHE: u8 = 0x45;
    /// Whether a colour is clamped or wraps.
    pub const COLCLAMP: u8 = 0x46;
    /// The pixel tests, first context.
    pub const TEST_1: u8 = 0x47;
    /// The pixel tests, second context.
    pub const TEST_2: u8 = 0x48;
    /// Whether each pixel's own alpha turns the blend on.
    pub const PABE: u8 = 0x49;
    /// The alpha bit set in what is drawn, first context.
    pub const FBA_1: u8 = 0x4a;
    /// The alpha bit set in what is drawn, second context.
    pub const FBA_2: u8 = 0x4b;
    /// The frame buffer, first context.
    pub const FRAME_1: u8 = 0x4c;
    /// The frame buffer, second context.
    pub const FRAME_2: u8 = 0x4d;
    /// The depth buffer, first context.
    pub const ZBUF_1: u8 = 0x4e;
    /// The depth buffer, second context.
    pub const ZBUF_2: u8 = 0x4f;
    /// The buffers of a transfer.
    pub const BITBLTBUF: u8 = 0x50;
    /// The corners of a transfer's rectangles.
    pub const TRXPOS: u8 = 0x51;
    /// The size of a transfer's rectangle.
    pub const TRXREG: u8 = 0x52;
    /// The direction of a transfer; writing it starts one.
    pub const TRXDIR: u8 = 0x53;
    /// Image data for a transfer, 64 bits of it.
    pub const HWREG: u8 = 0x54;
    /// Raises the `SIGNAL` event.
    pub const SIGNAL: u8 = 0x60;
    /// Raises the `FINISH` event.
    pub const FINISH: u8 = 0x61;
    /// Sets the label id. Unchecked.
    pub const LABEL: u8 = 0x62;
}

/// The pixel formats of a buffer.
pub mod psm {
    /// 32 bits: red in the lowest byte, then green, blue and alpha.
    pub const CT32: u64 = 0x00;
    /// 24 bits: as [`CT32`] without the alpha.
    pub const CT24: u64 = 0x01;
    /// 16 bits: five each of red (lowest), green and blue, and one of alpha.
    pub const CT16: u64 = 0x02;
    /// 16 bits, with the blocks of a page in another order.
    pub const CT16S: u64 = 0x0a;
    /// 8 bits: an index into a lookup table.
    pub const T8: u64 = 0x13;
    /// 4 bits: an index into a lookup table.
    pub const T4: u64 = 0x14;
    /// 8 bits of index in the byte a 24-bit pixel leaves free.
    pub const T8H: u64 = 0x1b;
    /// 4 bits of index in the low half of that byte.
    pub const T4HL: u64 = 0x24;
    /// 4 bits of index in the high half of that byte.
    pub const T4HH: u64 = 0x2c;
    /// 32 bits of depth. In `ZBUF` the formats are written without their upper two bits.
    pub const Z32: u64 = 0x30;
    /// 24 bits of depth.
    pub const Z24: u64 = 0x31;
    /// 16 bits of depth.
    pub const Z16: u64 = 0x32;
    /// 16 bits of depth, with the blocks of a page in another order.
    pub const Z16S: u64 = 0x3a;

    /// The bits of a pixel of `format`.
    pub const fn bits(format: u64) -> u32 {
        match format & 0x3f {
            CT16 | CT16S | Z16 | Z16S => 16,
            T8 | T8H => 8,
            T4 | T4HL | T4HH => 4,
            CT24 | Z24 => 24,
            _ => 32,
        }
    }

    /// How many pixels down a page of `format` is; it is 64 across, or 128 for the two formats of
    /// bare indices.
    pub const fn page_height(format: u64) -> u32 {
        match format & 0x3f {
            CT16 | CT16S | Z16 | Z16S | T8 => 64,
            T4 => 128,
            _ => 32,
        }
    }
}

/// The kinds of primitive, the low three bits of `PRIM`.
pub mod prim {
    /// A point a vertex.
    pub const POINT: u64 = 0;
    /// A line every two vertices.
    pub const LINE: u64 = 1;
    /// A line from each vertex to the next.
    pub const LINE_STRIP: u64 = 2;
    /// A triangle every three vertices.
    pub const TRIANGLE: u64 = 3;
    /// A triangle of each vertex and the two before it.
    pub const TRIANGLE_STRIP: u64 = 4;
    /// A triangle of each vertex, the one before it and the first.
    pub const TRIANGLE_FAN: u64 = 5;
    /// A rectangle between every two vertices, in the second one's colour.
    pub const SPRITE: u64 = 6;

    /// Colours are shaded between the vertices.
    pub const GOURAUD: u64 = 1 << 3;
    /// The primitive is textured.
    pub const TEXTURED: u64 = 1 << 4;
    /// The primitive is fogged.
    pub const FOGGED: u64 = 1 << 5;
    /// The primitive is blended with what is there.
    pub const BLENDED: u64 = 1 << 6;
    /// The primitive's edges are antialiased. Unchecked.
    pub const ANTIALIASED: u64 = 1 << 7;
    /// The texture coordinates are `UV`'s texels; clear, `ST`'s floats.
    pub const TEXELS: u64 = 1 << 8;
    /// The primitive is drawn in the second context.
    pub const SECOND_CONTEXT: u64 = 1 << 9;
    /// The fragment value is not interpolated. Unchecked.
    pub const FIXED_FRAGMENT: u64 = 1 << 10;
}

/// `PMODE`: which of the two read circuits are on. The first is laid over the second with a
/// fixed alpha of `alpha` (255 shows it alone). Bit 2 is set as every program sets it; what it
/// does is unchecked.
pub const fn pmode(first: bool, second: bool, alpha: u8) -> u64 {
    first as u64 | (second as u64) << 1 | 1 << 2 | 1 << 5 | (alpha as u64) << 8
}

/// `SMODE2`: whether the picture is interlaced, and whether each field reads every line of the
/// buffer (a frame) or every other line (a field).
pub const fn smode2(interlaced: bool, frame: bool) -> u64 {
    interlaced as u64 | (frame as u64) << 1
}

/// `DISPFB1` or `DISPFB2`: the buffer a read circuit reads, at `page` and `width` pixels wide
/// (a multiple of 64) in `format`, from the pixel (`x`, `y`) of it on.
pub const fn dispfb(page: u32, width: u32, format: u64, x: u32, y: u32) -> u64 {
    (page & 0x1ff) as u64
        | (((width / 64) & 0x3f) as u64) << 9
        | (format & 0x1f) << 15
        | ((x & 0x7ff) as u64) << 32
        | ((y & 0x7ff) as u64) << 43
}

/// `DISPLAY1` or `DISPLAY2`: where a read circuit's picture is on the screen and how large.
/// `x`, `y`, `width` and `height` are in the units of the video clock and of the lines; each
/// pixel of the buffer is `magnify_x` of those units wide and `magnify_y` lines high.
pub const fn display(x: u32, y: u32, magnify_x: u32, magnify_y: u32, width: u32, height: u32) -> u64 {
    (x & 0xfff) as u64
        | ((y & 0x7ff) as u64) << 12
        | ((magnify_x.wrapping_sub(1) & 0xf) as u64) << 23
        | ((magnify_y.wrapping_sub(1) & 3) as u64) << 27
        | ((width.wrapping_sub(1) & 0xfff) as u64) << 32
        | ((height.wrapping_sub(1) & 0x7ff) as u64) << 44
}

/// `BGCOLOR`: the colour behind the read circuits.
pub const fn bgcolor(r: u8, g: u8, b: u8) -> u64 {
    r as u64 | (g as u64) << 8 | (b as u64) << 16
}

/// `PRIM`: a kind of [`prim`] with its attribute bits.
pub const fn prim(kind: u64, attributes: u64) -> u64 {
    (kind & 7) | (attributes & 0x7f8)
}

/// `RGBAQ`: the colour, and `Q` as a float's bits.
pub const fn rgbaq(red: u8, green: u8, blue: u8, alpha: u8, q: u32) -> u64 {
    red as u64 | (green as u64) << 8 | (blue as u64) << 16 | (alpha as u64) << 24 | (q as u64) << 32
}

/// `ST`: the texture coordinates as two floats' bits.
pub const fn st(s: u32, t: u32) -> u64 {
    s as u64 | (t as u64) << 32
}

/// `UV`: the texture coordinates in texels with four bits of fraction.
pub const fn uv(u: u16, v: u16) -> u64 {
    (u & 0x3fff) as u64 | ((v & 0x3fff) as u64) << 16
}

/// `XYZ2` or `XYZ3`: the place with four bits of fraction, and the depth.
pub const fn xyz(x: u16, y: u16, z: u32) -> u64 {
    x as u64 | (y as u64) << 16 | (z as u64) << 32
}

/// `XYZF2` or `XYZF3`: the place, 24 bits of depth, and the fog.
pub const fn xyzf(x: u16, y: u16, z: u32, fog: u8) -> u64 {
    x as u64 | (y as u64) << 16 | ((z & 0xff_ffff) as u64) << 32 | (fog as u64) << 56
}

/// A texture, as `TEX0` wants it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tex0 {
    /// The texture's place, in blocks.
    pub block: u32,
    /// The width of its buffer in pixels, a multiple of 64.
    pub buffer_width: u32,
    /// Its format, of [`psm`].
    pub format: u64,
    /// The power of two its width is.
    pub width_log2: u32,
    /// The power of two its height is.
    pub height_log2: u32,
    /// The texture's alpha is used; clear, the vertex's.
    pub alpha: bool,
    /// How the texel and the vertex's colour make the pixel: 0 modulate, 1 decal, 2 and 3 the
    /// two highlights.
    pub function: u64,
    /// The lookup table's place, in blocks.
    pub clut_block: u32,
    /// The lookup table's format: [`psm::CT32`] or one of the two of 16 bits.
    pub clut_format: u64,
    /// The lookup table is a line of a buffer, placed by `TEXCLUT`; clear, a square of its own.
    pub clut_line: bool,
    /// Which sixteen entries of the table a texture of four bits starts at.
    pub clut_entry: u32,
    /// When the table is loaded: 0 never, 1 now, 2 to 5 as the chip's two address registers say.
    pub clut_load: u64,
}

impl Tex0 {
    /// The register's value.
    pub const fn bits(&self) -> u64 {
        (self.block & 0x3fff) as u64
            | (((self.buffer_width / 64) & 0x3f) as u64) << 14
            | (self.format & 0x3f) << 20
            | ((self.width_log2 & 0xf) as u64) << 26
            | ((self.height_log2 & 0xf) as u64) << 30
            | (self.alpha as u64) << 34
            | (self.function & 3) << 35
            | ((self.clut_block & 0x3fff) as u64) << 37
            | (self.clut_format & 0xf) << 51
            | (self.clut_line as u64) << 55
            | ((self.clut_entry & 0x1f) as u64) << 56
            | (self.clut_load & 7) << 61
    }
}

/// `TEX1`: whether a magnified texture is smoothed. The register's other fields, for mipmaps,
/// are left zero.
pub const fn tex1(smooth: bool) -> u64 {
    (smooth as u64) << 5
}

/// `TEXA`: the alpha a 24-bit texel gets, and those of a 16-bit texel by its alpha bit; with
/// `clear_black` a texel that is all zero is clear whatever they say.
pub const fn texa(alpha_0: u8, clear_black: bool, alpha_1: u8) -> u64 {
    alpha_0 as u64 | (clear_black as u64) << 15 | (alpha_1 as u64) << 32
}

/// `XYOFFSET`: what is taken from every vertex's place, with four bits of fraction.
pub const fn xyoffset(x: u16, y: u16) -> u64 {
    x as u64 | (y as u64) << 32
}

/// `SCISSOR`: the first and the last pixel drawn, across and down.
pub const fn scissor(x0: u32, x1: u32, y0: u32, y1: u32) -> u64 {
    (x0 & 0x7ff) as u64 | ((x1 & 0x7ff) as u64) << 16 | ((y0 & 0x7ff) as u64) << 32 | ((y1 & 0x7ff) as u64) << 48
}

/// `FRAME`: the buffer drawn into, at `page` and `width` pixels wide (a multiple of 64) in
/// `format`; a set bit of `mask` keeps that bit of every pixel as it is.
pub const fn frame(page: u32, width: u32, format: u64, mask: u32) -> u64 {
    (page & 0x1ff) as u64 | (((width / 64) & 0x3f) as u64) << 16 | (format & 0x3f) << 24 | (mask as u64) << 32
}

/// `ZBUF`: the depth buffer at `page` in `format` (one of the four depth formats of [`psm`]);
/// with `keep` nothing is written to it.
pub const fn zbuf(page: u32, format: u64, keep: bool) -> u64 {
    (page & 0x1ff) as u64 | (format & 0xf) << 24 | (keep as u64) << 32
}

/// The pixel tests, as `TEST` wants them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Test {
    /// The alpha test is on.
    pub alpha: bool,
    /// How a pixel's alpha is compared with the reference: 0 never passes, 1 always, then less,
    /// less or equal, equal, greater or equal, greater, not equal.
    pub alpha_method: u64,
    /// The reference.
    pub alpha_reference: u8,
    /// What a pixel that fails still writes: 0 nothing, 1 the frame buffer, 2 the depth buffer,
    /// 3 the colour without its alpha.
    pub alpha_fail: u64,
    /// The test of the alpha already in the frame buffer is on. Unchecked.
    pub destination_alpha: bool,
    /// The alpha bit that passes it. Unchecked.
    pub destination_alpha_pass: bool,
    /// The depth test is on.
    pub depth: bool,
    /// How a pixel's depth is compared with the buffer's: 0 never passes, 1 always, 2 greater or
    /// equal, 3 greater.
    pub depth_method: u64,
}

impl Test {
    /// The register's value.
    pub const fn bits(&self) -> u64 {
        self.alpha as u64
            | (self.alpha_method & 7) << 1
            | (self.alpha_reference as u64) << 4
            | (self.alpha_fail & 3) << 12
            | (self.destination_alpha as u64) << 14
            | (self.destination_alpha_pass as u64) << 15
            | (self.depth as u64) << 16
            | (self.depth_method & 3) << 17
    }
}

/// `ALPHA`: the blend `(A - B) * C / 128 + D`. `a`, `b` and `d` pick a colour (0 the pixel
/// drawn, 1 the one in the buffer, 2 zero) and `c` an alpha (0 the drawn pixel's, 1 the
/// buffer's, 2 `fixed`).
pub const fn alpha(a: u64, b: u64, c: u64, d: u64, fixed: u8) -> u64 {
    (a & 3) | (b & 3) << 2 | (c & 3) << 4 | (d & 3) << 6 | (fixed as u64) << 32
}

/// `BITBLTBUF` for a transfer from the program to the chip: the buffer written, at `block` and
/// `width` pixels wide (a multiple of 64) in `format`.
pub const fn bitbltbuf_to(block: u32, width: u32, format: u64) -> u64 {
    bitbltbuf(0, 0, 0, block, width, format)
}

/// `BITBLTBUF`: the buffer read and the buffer written, each by its block, its width in pixels
/// and its format.
pub const fn bitbltbuf(from_block: u32, from_width: u32, from_format: u64, to_block: u32, to_width: u32, to_format: u64) -> u64 {
    (from_block & 0x3fff) as u64
        | (((from_width / 64) & 0x3f) as u64) << 16
        | (from_format & 0x3f) << 24
        | ((to_block & 0x3fff) as u64) << 32
        | (((to_width / 64) & 0x3f) as u64) << 48
        | (to_format & 0x3f) << 56
}

/// `TRXPOS`: the upper left corner of the rectangle read and of the rectangle written.
pub const fn trxpos(from_x: u32, from_y: u32, to_x: u32, to_y: u32) -> u64 {
    (from_x & 0x7ff) as u64 | ((from_y & 0x7ff) as u64) << 16 | ((to_x & 0x7ff) as u64) << 32 | ((to_y & 0x7ff) as u64) << 48
}

/// `TRXREG`: the pixels across and down of a transfer.
pub const fn trxreg(width: u32, height: u32) -> u64 {
    (width & 0xfff) as u64 | ((height & 0xfff) as u64) << 32
}

/// `TRXDIR`: from the program to the chip.
pub const TRXDIR_TO_CHIP: u64 = 0;
/// `TRXDIR`: from the chip to the program. Unchecked: the repository's machine gives no data
/// back.
pub const TRXDIR_FROM_CHIP: u64 = 1;
/// `TRXDIR`: within the chip's memory.
pub const TRXDIR_WITHIN: u64 = 2;

/// Writes the privileged register at `offset`.
pub fn write(bus: &mut impl Bus, offset: u32, value: u64) {
    bus.write64(map::GS + offset, value);
}

/// The status register.
pub fn status(bus: &mut impl Bus) -> u64 {
    bus.read64(map::GS + privileged::CSR)
}

/// Resets the chip.
pub fn reset(bus: &mut impl Bus) {
    write(bus, privileged::CSR, csr::RESET);
}

/// Takes back the events whose bits are set in `events`.
pub fn acknowledge(bus: &mut impl Bus, events: u64) {
    write(bus, privileged::CSR, events & csr::EVENTS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn the_display_registers_have_their_fields_where_the_machine_reads_them() {
        assert_eq!(pmode(true, false, 0xff), 0xff25);
        assert_eq!(smode2(true, false), 1);
        assert_eq!(smode2(true, true), 3);
        // The machine's own test shows 640 by 448 from a buffer of ten units at its tenth page.
        assert_eq!(dispfb(0, 640, psm::CT32, 0, 0), 10 << 9);
        assert_eq!(dispfb(140, 640, psm::CT16, 3, 5), 0x8c | 10 << 9 | 2 << 15 | 3 << 32 | 5 << 43);
        assert_eq!(display(0, 0, 1, 1, 640, 448), 639 << 32 | 447 << 44);
        assert_eq!(display(632, 50, 4, 1, 2560, 448), 0x278 | 50 << 12 | 3 << 23 | 2559 << 32 | 447 << 44);
        assert_eq!(bgcolor(1, 2, 3), 0x03_0201);
    }

    #[test]
    fn the_drawing_registers_have_their_fields_where_the_machine_reads_them() {
        assert_eq!(prim(prim::SPRITE, prim::TEXTURED | prim::TEXELS), 6 | 1 << 4 | 1 << 8);
        assert_eq!(rgbaq(0xff, 0, 0, 0x80, 0x3f80_0000), 0x3f80_0000_8000_00ff);
        assert_eq!(xyz(10 << 4, 20 << 4, 7), 10 << 4 | (20 << 4) << 16 | 7 << 32);
        assert_eq!(xyzf(1, 2, 0x1ff_ffff, 0x40), 1 | 2 << 16 | 0xff_ffff << 32 | 0x40 << 56);
        assert_eq!(uv(2 << 4, 2 << 4), (2 << 4) | (2 << 4) << 16);
        assert_eq!(st(1, 2), 1 | 2 << 32);
        assert_eq!(frame(0, 640, psm::CT32, 0), 10 << 16);
        assert_eq!(frame(3, 512, psm::CT16, 0xff00_0000), 3 | 8 << 16 | 2 << 24 | 0xff00_0000 << 32);
        assert_eq!(zbuf(0x100, psm::Z24, true), 0x100 | 1 << 24 | 1 << 32);
        assert_eq!(scissor(0, 639, 0, 447), 639 << 16 | 447 << 48);
        assert_eq!(xyoffset(0x8000, 0x8000), 0x8000 | 0x8000 << 32);
        assert_eq!(alpha(0, 1, 2, 1, 0x40), 0b0110_0100 | 0x40 << 32);
        assert_eq!(texa(0x80, true, 0x80), 0x80 | 1 << 15 | 0x80 << 32);
        assert_eq!(tex1(true), 0x20);
    }

    #[test]
    fn a_texture_is_what_the_machines_test_writes() {
        // Decal, with the texture's alpha, 2 by 2 texels at block 0x2000.
        let texture = Tex0 { block: 0x2000, buffer_width: 64, width_log2: 1, height_log2: 1, alpha: true, function: 1, ..Tex0::default() };
        assert_eq!(texture.bits(), 0x2000 | 1 << 14 | 1 << 26 | 1 << 30 | 1 << 34 | 1 << 35);
        let indexed = Tex0 { format: psm::T8, clut_block: 0x3fff, clut_format: psm::CT16, clut_entry: 3, clut_load: 1, ..Tex0::default() };
        assert_eq!(indexed.bits(), 0x13 << 20 | 0x3fff << 37 | 2 << 51 | 3 << 56 | 1 << 61);
    }

    #[test]
    fn the_tests_have_their_fields() {
        let test =
            Test { alpha: true, alpha_method: 6, alpha_reference: 0x80, alpha_fail: 1, depth: true, depth_method: 2, ..Test::default() };
        assert_eq!(test.bits(), 1 | 6 << 1 | 0x80 << 4 | 1 << 12 | 1 << 16 | 2 << 17);
    }

    #[test]
    fn a_transfers_registers_are_what_the_machines_test_writes() {
        assert_eq!(bitbltbuf_to(0x2000, 64, psm::CT32), 0x2000 << 32 | 1 << 48);
        assert_eq!(bitbltbuf(0x1000, 128, psm::CT16, 0x1000, 128, psm::CT16), (0x1000 | 2 << 16 | 2 << 24) * (1 | 1 << 32));
        assert_eq!(trxpos(0, 0, 3, 2), 3 << 32 | 2 << 48);
        assert_eq!(trxreg(70, 40), 0x46 | 40 << 32);
    }

    #[test]
    fn the_formats_have_their_bits_and_their_pages() {
        assert_eq!([psm::CT32, psm::CT24, psm::CT16S, psm::T8, psm::T4HH, psm::Z16].map(psm::bits), [32, 24, 16, 8, 4, 16]);
        assert_eq!([psm::CT32, psm::CT16, psm::T8, psm::T4, psm::T8H].map(psm::page_height), [32, 64, 64, 128, 32]);
    }

    #[test]
    fn the_privileged_registers_are_written_whole() {
        let mut bus = Fake::new();
        reset(&mut bus);
        acknowledge(&mut bus, csr::VSINT | csr::RESET);
        write(&mut bus, privileged::DISPFB1, 7);
        assert!(bus.wrote(&[(0x1200_1000, 64, 0x200), (0x1200_1000, 64, 8), (0x1200_0070, 64, 7)]));
        bus.set(0x1200_1000, 64, 0x2008);
        assert_eq!(status(&mut bus) & csr::FIELD, csr::FIELD);
    }
}
