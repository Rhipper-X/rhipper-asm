//! The GPU: a megabyte of video memory, 1024 by 512 pixels of sixteen bits, which it draws
//! into and shows a part of. It has two ports. `GP0` takes drawing commands and the words of a
//! copy; `GP1` takes the display's settings. A read of the first port gives the words of a copy
//! out of the video memory, a read of the second the status.
//!
//! [`gp0`] and [`gp1`] build the words of each command. A drawing command is a packet of one to
//! twelve words, the command in the top byte of the first; a packet goes to `GP0` word by word
//! or, as a node of a list in the RAM, by DMA ([`crate::dma::send_list`]).

use crate::bus::{self, Bus, Stuck};
use crate::map::GPU;

/// The drawing port, when written.
pub const GP0: u32 = GPU;
/// The words of a copy out of the video memory, or the answer to [`gp1::info`], when read.
pub const READ: u32 = GPU;
/// The display port, when written.
pub const GP1: u32 = GPU + 0x04;
/// The status, when read.
pub const STATUS: u32 = GPU + 0x04;

/// The video memory's width in pixels.
pub const VRAM_WIDTH: u32 = 1024;
/// The video memory's height in pixels.
pub const VRAM_HEIGHT: u32 = 512;

flags! {
    /// The status register.
    Status: u32 {
        /// The texture page's column, in steps of 64 pixels: four bits.
        PAGE_X = 0xf;
        /// The texture page is in the lower half of the video memory.
        PAGE_Y = 1 << 4;
        /// How a half-transparent pixel blends: two bits.
        BLEND = 3 << 5;
        /// The texture's depth: two bits, 0 for 4, 1 for 8, 2 for 15.
        DEPTH = 3 << 7;
        /// Shaded and textured pixels are dithered.
        DITHER = 1 << 9;
        /// Drawing reaches the part of the video memory that is shown.
        DRAW_TO_DISPLAY = 1 << 10;
        /// Each pixel drawn gets its mask bit set.
        SET_MASK = 1 << 11;
        /// A pixel whose mask bit is set is not drawn over.
        CHECK_MASK = 1 << 12;
        /// The field, which reads as set outside interlace.
        FIELD = 1 << 13;
        /// Textures are off, where [`gp1::allow_texture_disable`] allowed it.
        TEXTURE_DISABLE = 1 << 15;
        /// The width is 368 pixels, whatever [`Status::WIDTH`] says.
        WIDTH_368 = 1 << 16;
        /// The width: two bits, 256, 320, 512 or 640 pixels.
        WIDTH = 3 << 17;
        /// The height is 480 lines where the picture is interlaced; clear, 240.
        HEIGHT_480 = 1 << 19;
        /// The European television system; clear, the American.
        PAL = 1 << 20;
        /// The display reads the video memory three bytes a pixel.
        COLOR_24 = 1 << 21;
        /// The picture is interlaced.
        INTERLACE = 1 << 22;
        /// The display is off.
        DISPLAY_OFF = 1 << 23;
        /// A drawing command asked for the GPU's interrupt.
        INTERRUPT = 1 << 24;
        /// The GPU asks the DMA for words, by the direction [`gp1::dma_direction`] set.
        DMA_REQUEST = 1 << 25;
        /// Ready for a command's first word.
        READY_FOR_COMMAND = 1 << 26;
        /// A copy out of the video memory has words to read.
        READY_TO_SEND = 1 << 27;
        /// Ready for a block of words by DMA.
        READY_FOR_BLOCK = 1 << 28;
        /// The DMA's direction: two bits.
        DMA_DIRECTION = 3 << 29;
        /// The beam is on an odd line, or in interlace an odd field, outside the vertical blank.
        ODD_LINE = 1 << 31;
    }
}

/// A colour: eight bits each of red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// The colour as a command word holds it: red lowest.
    pub const fn word(self) -> u32 {
        self.0 as u32 | (self.1 as u32) << 8 | (self.2 as u32) << 16
    }

    /// The colour as a pixel of the video memory: five bits each, red lowest, the mask bit clear.
    pub const fn pixel(self) -> u16 {
        pixel(self.0 >> 3, self.1 >> 3, self.2 >> 3, false)
    }
}

/// A pixel of the video memory from five bits each of red, green and blue and the mask bit.
pub const fn pixel(red: u8, green: u8, blue: u8, mask: bool) -> u16 {
    (red as u16 & 0x1f) | (green as u16 & 0x1f) << 5 | (blue as u16 & 0x1f) << 10 | (mask as u16) << 15
}

/// A place in a packet: a corner, by the drawing offset, eleven signed bits each way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Point(pub i16, pub i16);

impl Point {
    /// The point as a packet's word.
    pub const fn word(self) -> u32 {
        (self.0 as u32 & 0x7ff) | (self.1 as u32 & 0x7ff) << 16
    }
}

/// A texel of the texture page: across and down, eight bits each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Texel(pub u8, pub u8);

/// A place or a size in the video memory as a copy's word holds it: across below, down above.
pub const fn xy(x: u32, y: u32) -> u32 {
    (x & 0xffff) | (y & 0xffff) << 16
}

/// A palette's place in the video memory, as a textured packet names it: the column in steps of
/// sixteen pixels and the row.
pub const fn clut(x: u32, y: u32) -> u16 {
    ((x / 16) & 0x3f) as u16 | ((y & 0x1ff) as u16) << 6
}

/// A texture page: its column in steps of 64 pixels, whether it is in the lower half, how
/// half-transparency blends (0 to 3) and the texture's depth (0 for 4 bits, 1 for 8, 2 for 15).
/// These are the low nine bits of [`gp0::draw_mode`] and what a textured polygon carries.
pub const fn page(column: u32, lower: bool, blend: u32, depth: u32) -> u16 {
    ((column & 0xf) | (lower as u32) << 4 | (blend & 3) << 5 | (depth & 3) << 7) as u16
}

/// The words of the drawing port's commands.
pub mod gp0 {
    use super::{Point, Rgb, Texel, xy};

    /// Does nothing.
    pub const NOP: u8 = 0x00;
    /// Forgets the texture cache.
    pub const CLEAR_CACHE: u8 = 0x01;
    /// Fills a rectangle of the video memory.
    pub const FILL: u8 = 0x02;
    /// Asks for the GPU's interrupt.
    pub const INTERRUPT: u8 = 0x1f;
    /// A polygon, with the `POLYGON_*`, [`RAW`] and [`BLEND`] bits.
    pub const POLYGON: u8 = 0x20;
    /// A line, with [`LINE_SHADED`], [`LINE_MANY`] and [`BLEND`].
    pub const LINE: u8 = 0x40;
    /// A rectangle, with the `RECTANGLE_*`, [`TEXTURED`], [`RAW`] and [`BLEND`] bits.
    pub const RECTANGLE: u8 = 0x60;
    /// Copies a rectangle inside the video memory.
    pub const COPY: u8 = 0x80;
    /// Takes the words that follow as a rectangle's pixels.
    pub const LOAD: u8 = 0xa0;
    /// Gives a rectangle's pixels to reads of the port.
    pub const STORE: u8 = 0xc0;
    /// Sets the texture page and the drawing mode.
    pub const DRAW_MODE: u8 = 0xe1;
    /// Sets the texture window.
    pub const TEXTURE_WINDOW: u8 = 0xe2;
    /// Sets the drawing area's top left corner.
    pub const AREA_TOP_LEFT: u8 = 0xe3;
    /// Sets the drawing area's bottom right corner.
    pub const AREA_BOTTOM_RIGHT: u8 = 0xe4;
    /// Sets the drawing offset.
    pub const OFFSET: u8 = 0xe5;
    /// Sets the mask bit's handling.
    pub const MASK: u8 = 0xe6;

    /// The texture's colour is taken as it is, not multiplied by the packet's.
    pub const RAW: u8 = 0x01;
    /// The primitive is half transparent.
    pub const BLEND: u8 = 0x02;
    /// The primitive has a texture.
    pub const TEXTURED: u8 = 0x04;
    /// A polygon has four corners; clear, three.
    pub const POLYGON_QUAD: u8 = 0x08;
    /// A polygon has a colour at each corner.
    pub const POLYGON_SHADED: u8 = 0x10;
    /// A line goes on through more points, to [`LINE_END`].
    pub const LINE_MANY: u8 = 0x08;
    /// A line has a colour at each point.
    pub const LINE_SHADED: u8 = 0x10;
    /// A rectangle of one pixel.
    pub const RECTANGLE_1: u8 = 0x08;
    /// A rectangle of 8 by 8 pixels.
    pub const RECTANGLE_8: u8 = 0x10;
    /// A rectangle of 16 by 16 pixels.
    pub const RECTANGLE_16: u8 = 0x18;

    /// The word that ends a line of many points.
    pub const LINE_END: u32 = 0x5555_5555;

    /// The first word of a packet: the command over a colour.
    pub const fn head(command: u8, color: Rgb) -> u32 {
        (command as u32) << 24 | color.word()
    }

    /// How many words the packet of `command` has, its first among them. A load goes on with its
    /// pixels and a line of many points with its points, past these.
    pub const fn words(command: u8) -> usize {
        match command {
            0x02 | 0xa0..=0xdf => 3,
            0x20..=0x3f => {
                let corners = if command & POLYGON_QUAD != 0 { 4 } else { 3 };
                let each = 1 + (command & TEXTURED != 0) as usize;
                let colors = if command & POLYGON_SHADED != 0 { corners - 1 } else { 0 };
                1 + corners * each + colors
            }
            0x40..=0x5f => {
                if command & LINE_SHADED != 0 {
                    4
                } else {
                    3
                }
            }
            0x60..=0x7f => 2 + (command & TEXTURED != 0) as usize + (command & 0x18 == 0) as usize,
            0x80..=0x9f => 4,
            _ => 1,
        }
    }

    /// Fills `width` by `height` pixels at (`x`, `y`) of the video memory with one colour,
    /// whatever the drawing area and the mask say. The left edge and the width go in steps of
    /// sixteen pixels.
    pub const fn fill(color: Rgb, x: u32, y: u32, width: u32, height: u32) -> [u32; 3] {
        [head(FILL, color), xy(x, y), xy(width, height)]
    }

    /// A triangle of one colour.
    pub const fn triangle(color: Rgb, corners: [Point; 3]) -> [u32; 4] {
        [head(POLYGON, color), corners[0].word(), corners[1].word(), corners[2].word()]
    }

    /// A four-cornered polygon of one colour: two triangles, of the first three corners and of
    /// the last three.
    pub const fn quad(color: Rgb, corners: [Point; 4]) -> [u32; 5] {
        [head(POLYGON | POLYGON_QUAD, color), corners[0].word(), corners[1].word(), corners[2].word(), corners[3].word()]
    }

    /// A triangle with a colour at each corner.
    pub const fn shaded_triangle(corners: [(Rgb, Point); 3]) -> [u32; 6] {
        [
            head(POLYGON | POLYGON_SHADED, corners[0].0),
            corners[0].1.word(),
            corners[1].0.word(),
            corners[1].1.word(),
            corners[2].0.word(),
            corners[2].1.word(),
        ]
    }

    /// A four-cornered polygon with a colour at each corner.
    pub const fn shaded_quad(corners: [(Rgb, Point); 4]) -> [u32; 8] {
        [
            head(POLYGON | POLYGON_SHADED | POLYGON_QUAD, corners[0].0),
            corners[0].1.word(),
            corners[1].0.word(),
            corners[1].1.word(),
            corners[2].0.word(),
            corners[2].1.word(),
            corners[3].0.word(),
            corners[3].1.word(),
        ]
    }

    /// A texel's word: the texel below, and above it what the packet carries with that corner.
    const fn texel(at: Texel, above: u16) -> u32 {
        at.0 as u32 | (at.1 as u32) << 8 | (above as u32) << 16
    }

    /// A textured triangle. `color` multiplies the texture, `80` in each part leaving it as it
    /// is; `clut` is [`super::clut`] and `page` is [`super::page`].
    pub const fn textured_triangle(color: Rgb, corners: [(Point, Texel); 3], clut: u16, page: u16) -> [u32; 7] {
        [
            head(POLYGON | TEXTURED, color),
            corners[0].0.word(),
            texel(corners[0].1, clut),
            corners[1].0.word(),
            texel(corners[1].1, page),
            corners[2].0.word(),
            texel(corners[2].1, 0),
        ]
    }

    /// A textured four-cornered polygon.
    pub const fn textured_quad(color: Rgb, corners: [(Point, Texel); 4], clut: u16, page: u16) -> [u32; 9] {
        [
            head(POLYGON | TEXTURED | POLYGON_QUAD, color),
            corners[0].0.word(),
            texel(corners[0].1, clut),
            corners[1].0.word(),
            texel(corners[1].1, page),
            corners[2].0.word(),
            texel(corners[2].1, 0),
            corners[3].0.word(),
            texel(corners[3].1, 0),
        ]
    }

    /// A line of one colour.
    pub const fn line(color: Rgb, from: Point, to: Point) -> [u32; 3] {
        [head(LINE, color), from.word(), to.word()]
    }

    /// A line that goes from one colour to another.
    pub const fn shaded_line(from: (Rgb, Point), to: (Rgb, Point)) -> [u32; 4] {
        [head(LINE | LINE_SHADED, from.0), from.1.word(), to.0.word(), to.1.word()]
    }

    /// A rectangle of one colour, `width` by `height` pixels with its top left corner at `at`.
    pub const fn rectangle(color: Rgb, at: Point, width: u32, height: u32) -> [u32; 3] {
        [head(RECTANGLE, color), at.word(), xy(width, height)]
    }

    /// A textured rectangle, its texture from `from` on in the page [`draw_mode`] set.
    pub const fn sprite(color: Rgb, at: Point, from: Texel, clut: u16, width: u32, height: u32) -> [u32; 4] {
        [head(RECTANGLE | TEXTURED, color), at.word(), texel(from, clut), xy(width, height)]
    }

    /// Copies `width` by `height` pixels of the video memory from one place to another.
    pub const fn copy(from: (u32, u32), to: (u32, u32), width: u32, height: u32) -> [u32; 4] {
        [head(COPY, Rgb(0, 0, 0)), xy(from.0, from.1), xy(to.0, to.1), xy(width, height)]
    }

    /// Starts a load of `width` by `height` pixels at (`x`, `y`): the pixels follow, two a word,
    /// the first in the lower half, rows one after another with no padding between them.
    pub const fn load(x: u32, y: u32, width: u32, height: u32) -> [u32; 3] {
        [head(LOAD, Rgb(0, 0, 0)), xy(x, y), xy(width, height)]
    }

    /// Starts a copy of `width` by `height` pixels at (`x`, `y`) out to reads of the port.
    pub const fn store(x: u32, y: u32, width: u32, height: u32) -> [u32; 3] {
        [head(STORE, Rgb(0, 0, 0)), xy(x, y), xy(width, height)]
    }

    /// The words a load or a store of this many pixels moves.
    pub const fn pixel_words(width: u32, height: u32) -> u32 {
        (width * height).div_ceil(2)
    }

    /// Sets the texture page ([`super::page`]), whether pixels are dithered and whether drawing
    /// reaches the part that is shown.
    pub const fn draw_mode(page: u16, dither: bool, draw_to_display: bool) -> u32 {
        (DRAW_MODE as u32) << 24 | page as u32 & 0x1ff | (dither as u32) << 9 | (draw_to_display as u32) << 10
    }

    /// Sets the texture window: a mask and an offset each way, in steps of eight texels.
    pub const fn texture_window(mask: (u32, u32), offset: (u32, u32)) -> u32 {
        (TEXTURE_WINDOW as u32) << 24 | mask.0 & 0x1f | (mask.1 & 0x1f) << 5 | (offset.0 & 0x1f) << 10 | (offset.1 & 0x1f) << 15
    }

    /// Sets the first pixel of the video memory that is drawn to.
    pub const fn area_top_left(x: u32, y: u32) -> u32 {
        (AREA_TOP_LEFT as u32) << 24 | x & 0x3ff | (y & 0x1ff) << 10
    }

    /// Sets the last pixel of the video memory that is drawn to.
    pub const fn area_bottom_right(x: u32, y: u32) -> u32 {
        (AREA_BOTTOM_RIGHT as u32) << 24 | x & 0x3ff | (y & 0x1ff) << 10
    }

    /// Sets what is added to every corner: eleven signed bits each way.
    pub const fn offset(x: i32, y: i32) -> u32 {
        (OFFSET as u32) << 24 | x as u32 & 0x7ff | (y as u32 & 0x7ff) << 11
    }

    /// Sets whether drawn pixels get their mask bit and whether masked pixels are kept.
    pub const fn mask(set: bool, check: bool) -> u32 {
        (MASK as u32) << 24 | set as u32 | (check as u32) << 1
    }
}

/// The words of the display port's commands.
pub mod gp1 {
    /// Resets the GPU: the display off, every setting zero; the video memory stays.
    pub const RESET: u32 = 0x00 << 24;
    /// Drops the commands that wait and ends a copy under way.
    pub const RESET_COMMANDS: u32 = 0x01 << 24;
    /// Lowers the interrupt a drawing command asked for.
    pub const ACKNOWLEDGE: u32 = 0x02 << 24;

    /// The DMA is off.
    pub const DMA_OFF: u32 = 0;
    /// The GPU asks always, as its FIFO does.
    pub const DMA_FIFO: u32 = 1;
    /// The GPU takes words from the DMA.
    pub const DMA_TO_GPU: u32 = 2;
    /// The GPU gives the words of a copy out to the DMA.
    pub const DMA_FROM_GPU: u32 = 3;

    /// The width of 256 pixels, in a [`display_mode`].
    pub const WIDTH_256: u32 = 0;
    /// The width of 320 pixels.
    pub const WIDTH_320: u32 = 1;
    /// The width of 512 pixels.
    pub const WIDTH_512: u32 = 2;
    /// The width of 640 pixels.
    pub const WIDTH_640: u32 = 3;
    /// 480 lines, with [`INTERLACE`]; clear, 240.
    pub const HEIGHT_480: u32 = 1 << 2;
    /// The European television system.
    pub const PAL: u32 = 1 << 3;
    /// Three bytes a pixel.
    pub const COLOR_24: u32 = 1 << 4;
    /// The picture is interlaced.
    pub const INTERLACE: u32 = 1 << 5;
    /// The width of 368 pixels, over the other widths.
    pub const WIDTH_368: u32 = 1 << 6;

    /// Turns the display on or off.
    pub const fn display(on: bool) -> u32 {
        0x03 << 24 | !on as u32
    }

    /// Sets the DMA's direction: one of the `DMA_*` values.
    pub const fn dma_direction(direction: u32) -> u32 {
        0x04 << 24 | direction & 3
    }

    /// Sets the pixel of the video memory the picture starts at.
    pub const fn display_start(x: u32, y: u32) -> u32 {
        0x05 << 24 | x & 0x3ff | (y & 0x1ff) << 10
    }

    /// Sets where on a scanline the picture starts and ends, in cycles of the video clock.
    pub const fn horizontal_range(from: u32, to: u32) -> u32 {
        0x06 << 24 | from & 0xfff | (to & 0xfff) << 12
    }

    /// Sets the scanlines the picture starts and ends at.
    pub const fn vertical_range(from: u32, to: u32) -> u32 {
        0x07 << 24 | from & 0x3ff | (to & 0x3ff) << 10
    }

    /// Sets the display mode from the width and the other bits of this module.
    pub const fn display_mode(bits: u32) -> u32 {
        0x08 << 24 | bits & 0xff
    }

    /// Allows [`super::gp0::draw_mode`]'s texture disable bit, or not.
    pub const fn allow_texture_disable(allow: bool) -> u32 {
        0x09 << 24 | allow as u32
    }

    /// The texture window, as [`info`] answers it.
    pub const INFO_TEXTURE_WINDOW: u32 = 2;
    /// The drawing area's top left corner.
    pub const INFO_AREA_TOP_LEFT: u32 = 3;
    /// The drawing area's bottom right corner.
    pub const INFO_AREA_BOTTOM_RIGHT: u32 = 4;
    /// The drawing offset.
    pub const INFO_OFFSET: u32 = 5;
    /// The GPU's version: 2 on the later consoles.
    pub const INFO_VERSION: u32 = 7;

    /// Asks for one of the `INFO_*` values, which the next read of the first port gives.
    pub const fn info(which: u32) -> u32 {
        0x10 << 24 | which & 7
    }
}

/// The status now.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read32(STATUS))
}

/// Writes a word to the display port.
pub fn control(bus: &mut impl Bus, word: u32) {
    bus.write32(GP1, word);
}

/// Writes a packet's words to the drawing port, one after another.
pub fn send(bus: &mut impl Bus, words: &[u32]) {
    for &word in words {
        bus.write32(GP0, word);
    }
}

/// Waits until the GPU is ready for a command, for at most `limit` reads of the status.
pub fn wait_ready(bus: &mut impl Bus, limit: u32) -> Result<Status, Stuck> {
    bus::wait_set(bus, STATUS, Status::READY_FOR_COMMAND.0, limit).map(Status)
}

/// Asks for one of the `gp1::INFO_*` values and reads it.
pub fn info(bus: &mut impl Bus, which: u32) -> u32 {
    control(bus, gp1::info(which));
    bus.read32(READ)
}

/// Loads `width` by `height` pixels at (`x`, `y`) of the video memory from `pixels`, which gives
/// them row by row; pixels it does not give are zero.
pub fn load(bus: &mut impl Bus, x: u32, y: u32, width: u32, height: u32, pixels: impl IntoIterator<Item = u16>) {
    send(bus, &gp0::load(x, y, width, height));
    let mut pixels = pixels.into_iter();
    for _ in 0..gp0::pixel_words(width, height) {
        let (low, high) = (pixels.next().unwrap_or(0), pixels.next().unwrap_or(0));
        bus.write32(GP0, u32::from(low) | u32::from(high) << 16);
    }
}

/// Reads `width` by `height` pixels at (`x`, `y`) of the video memory, and hands each to `take`
/// row by row. The GPU may take `limit` reads of the status to have the pixels ready.
pub fn store(bus: &mut impl Bus, x: u32, y: u32, width: u32, height: u32, limit: u32, mut take: impl FnMut(u16)) -> Result<(), Stuck> {
    send(bus, &gp0::store(x, y, width, height));
    bus::wait_set(bus, STATUS, Status::READY_TO_SEND.0, limit)?;
    let mut left = width * height;
    for _ in 0..gp0::pixel_words(width, height) {
        let word = bus.read32(READ);
        take(word as u16);
        if left > 1 {
            take((word >> 16) as u16);
        }
        left = left.saturating_sub(2);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_packet_has_the_words_its_command_says() {
        let red = Rgb(255, 0, 0);
        let at = [Point(0, 0), Point(10, 0), Point(0, 10), Point(10, 10)];
        let texels = [Texel(0, 0); 4];
        let count = |words: &[u32]| (words.len(), gp0::words((words[0] >> 24) as u8));
        let same = |words: &[u32]| {
            let (built, said) = count(words);
            assert_eq!(built, said, "command {:#04x}", words[0] >> 24);
        };
        same(&gp0::fill(red, 0, 0, 16, 16));
        same(&gp0::triangle(red, [at[0], at[1], at[2]]));
        same(&gp0::quad(red, at));
        same(&gp0::shaded_triangle([(red, at[0]), (red, at[1]), (red, at[2])]));
        same(&gp0::shaded_quad([(red, at[0]), (red, at[1]), (red, at[2]), (red, at[3])]));
        same(&gp0::textured_triangle(red, [(at[0], texels[0]), (at[1], texels[1]), (at[2], texels[2])], 0, 0));
        same(&gp0::textured_quad(red, [(at[0], texels[0]), (at[1], texels[1]), (at[2], texels[2]), (at[3], texels[3])], 0, 0));
        same(&gp0::line(red, at[0], at[1]));
        same(&gp0::shaded_line((red, at[0]), (red, at[1])));
        same(&gp0::rectangle(red, at[0], 4, 4));
        same(&gp0::sprite(red, at[0], texels[0], 0, 4, 4));
        same(&gp0::copy((0, 0), (16, 16), 4, 4));
        same(&gp0::load(0, 0, 4, 4));
        same(&gp0::store(0, 0, 4, 4));
        assert_eq!(gp0::words(gp0::RECTANGLE | gp0::RECTANGLE_8), 2);
        assert_eq!(gp0::words(gp0::DRAW_MODE), 1);
    }

    #[test]
    fn the_words_hold_their_fields_where_the_gpu_reads_them() {
        assert_eq!(gp0::fill(Rgb(0x10, 0x20, 0x30), 16, 32, 320, 240), [0x0230_2010, 0x0020_0010, 0x00f0_0140]);
        assert_eq!(Point(-1, 2).word(), 0x0002_07ff);
        assert_eq!(Rgb(0xff, 0, 0xff).pixel(), 0x7c1f);
        assert_eq!(clut(320, 256), 0x4014);
        assert_eq!(page(5, true, 0, 1), 0x95);
        assert_eq!(gp0::draw_mode(page(5, true, 0, 1), true, true), 0xe100_0695);
        assert_eq!(gp0::area_bottom_right(319, 239), 0xe403_bd3f);
        assert_eq!(gp0::offset(-1, 1), 0xe500_0fff);
        assert_eq!(gp1::display(true), 0x0300_0000);
        assert_eq!(gp1::display_start(0, 256), 0x0504_0000);
        assert_eq!(gp1::display_mode(gp1::WIDTH_320 | gp1::PAL), 0x0800_0009);
        assert_eq!(gp1::horizontal_range(0x260, 0xc60), 0x06c6_0260);
        assert_eq!(gp1::vertical_range(0x10, 0x100), 0x0704_0010);
    }

    #[test]
    fn a_load_sends_its_header_and_the_pixels_two_a_word() {
        let mut bus = Fake::new();
        load(&mut bus, 4, 8, 3, 1, [1, 2, 3]);
        assert!(bus.wrote(&[(GP0, 0xa000_0000), (GP0, 0x0008_0004), (GP0, 0x0001_0003), (GP0, 0x0002_0001), (GP0, 0x0000_0003)]));
        bus.clear_log();
        bus.reply(READ, 0x0002_0001);
        bus.reply(READ, 0x0000_0003);
        let mut got = [0u16; 3];
        let mut n = 0;
        bus.set(STATUS, Status::READY_TO_SEND.0);
        store(&mut bus, 4, 8, 3, 1, 2, |pixel| {
            got[n] = pixel;
            n += 1;
        })
        .unwrap();
        assert_eq!((got, n), ([1, 2, 3], 3));
        assert!(wait_ready(&mut bus, 2).is_err());
        bus.set(STATUS, Status::READY_FOR_COMMAND.0);
        assert!(wait_ready(&mut bus, 2).is_ok());
        assert!(store(&mut bus, 0, 0, 1, 1, 2, |_| {}).is_err());
    }
}
