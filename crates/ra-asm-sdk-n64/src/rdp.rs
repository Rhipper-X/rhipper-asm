//! The RDP's drawing commands, built as 64-bit words. A command's number is in bits 56 to 61 of
//! its first word. Most commands are one word; a textured rectangle is two, and a triangle is
//! four and more with what it carries.
//!
//! Screen coordinates are fixed point with two bits of fraction, so a pixel is four; [`px`]
//! makes one from a whole pixel. Texture coordinates have five bits of fraction and their steps
//! ten. The functions take the fixed-point values and mask each to its field.

/// One 64-bit word of a command list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Command(pub u64);

/// The commands' numbers.
pub mod op {
    /// The first of the eight triangles; the low three bits say what it carries.
    pub const TRIANGLE: u8 = 0x08;
    /// A rectangle with a texture.
    pub const TEXTURE_RECTANGLE: u8 = 0x24;
    /// A rectangle with a texture whose axes are swapped.
    pub const TEXTURE_RECTANGLE_FLIP: u8 = 0x25;
    /// Waits for a texture load to end.
    pub const SYNC_LOAD: u8 = 0x26;
    /// Waits for the pipeline to drain, before the modes change.
    pub const SYNC_PIPE: u8 = 0x27;
    /// Waits for the tiles to be free, before one changes.
    pub const SYNC_TILE: u8 = 0x28;
    /// Waits for everything drawn and raises the RDP's interrupt.
    pub const SYNC_FULL: u8 = 0x29;
    /// The green and blue of the colour key.
    pub const SET_KEY_GB: u8 = 0x2a;
    /// The red of the colour key.
    pub const SET_KEY_R: u8 = 0x2b;
    /// The colour conversion's coefficients.
    pub const SET_CONVERT: u8 = 0x2c;
    /// The rectangle drawing is kept to.
    pub const SET_SCISSOR: u8 = 0x2d;
    /// The depth of primitives that carry none.
    pub const SET_PRIMITIVE_DEPTH: u8 = 0x2e;
    /// The modes of the whole pipeline.
    pub const SET_OTHER_MODES: u8 = 0x2f;
    /// Loads a palette into the texture memory.
    pub const LOAD_PALETTE: u8 = 0x30;
    /// The part of a tile that is used.
    pub const SET_TILE_SIZE: u8 = 0x32;
    /// Loads a texture as one run of texels.
    pub const LOAD_BLOCK: u8 = 0x33;
    /// Loads a rectangle of a texture.
    pub const LOAD_TILE: u8 = 0x34;
    /// Describes a tile: a texture in the texture memory.
    pub const SET_TILE: u8 = 0x35;
    /// A rectangle of one colour.
    pub const FILL_RECTANGLE: u8 = 0x36;
    /// The colour of the fill mode.
    pub const SET_FILL_COLOUR: u8 = 0x37;
    /// The fog's colour.
    pub const SET_FOG_COLOUR: u8 = 0x38;
    /// The blender's colour.
    pub const SET_BLEND_COLOUR: u8 = 0x39;
    /// The primitive's colour.
    pub const SET_PRIMITIVE_COLOUR: u8 = 0x3a;
    /// The environment's colour.
    pub const SET_ENVIRONMENT_COLOUR: u8 = 0x3b;
    /// The colour combiner's inputs.
    pub const SET_COMBINE: u8 = 0x3c;
    /// The image textures are loaded from.
    pub const SET_TEXTURE_IMAGE: u8 = 0x3d;
    /// The depth buffer.
    pub const SET_DEPTH_IMAGE: u8 = 0x3e;
    /// The image drawn into.
    pub const SET_COLOUR_IMAGE: u8 = 0x3f;
}

/// The bits of an image's address.
pub const ADDRESS_MASK: u64 = 0x00ff_ffff;

const fn head(op: u8) -> u64 {
    (op as u64 & 0x3f) << 56
}

/// A field of `bits` bits at `shift`.
const fn field(value: u32, bits: u32, shift: u32) -> u64 {
    (value as u64 & ((1 << bits) - 1)) << shift
}

/// A whole pixel as a screen coordinate.
pub const fn px(pixels: u32) -> u32 {
    pixels << 2
}

impl Command {
    /// The command's number, when this word is a command's first.
    pub const fn op(self) -> u8 {
        ((self.0 >> 56) & 0x3f) as u8
    }

    /// How many words the command with this first word is.
    pub const fn words(self) -> usize {
        words(self.op())
    }
}

/// How many words the command numbered `op` is.
pub const fn words(op: u8) -> usize {
    match op & 0x3f {
        0x08..=0x0f => Triangle::from_op(op).words(),
        op::TEXTURE_RECTANGLE | op::TEXTURE_RECTANGLE_FLIP => 2,
        _ => 1,
    }
}

/// How an image's pixels are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Red, green, blue and alpha.
    Rgba = 0,
    /// Luminance and two colour differences.
    Yuv = 1,
    /// An index into a palette.
    Index = 2,
    /// An intensity and an alpha.
    IntensityAlpha = 3,
    /// An intensity.
    Intensity = 4,
}

/// The bits of one pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Bits4 = 0,
    Bits8 = 1,
    Bits16 = 2,
    Bits32 = 3,
}

impl Size {
    /// The bits of one pixel, as a number.
    pub const fn bits(self) -> u32 {
        4 << self as u32
    }
}

/// An image command: a format, a size, a width in pixels and an address in RDRAM.
const fn image(op: u8, format: Format, size: Size, width: u32, address: u32) -> Command {
    Command(
        head(op)
            | field(format as u32, 3, 53)
            | field(size as u32, 2, 51)
            | field(width.wrapping_sub(1), 10, 32)
            | (address as u64 & ADDRESS_MASK),
    )
}

/// Sets the image drawn into: `width` pixels a row at `address` of RDRAM.
pub const fn set_colour_image(format: Format, size: Size, width: u32, address: u32) -> Command {
    image(op::SET_COLOUR_IMAGE, format, size, width, address)
}

/// Sets the image textures are loaded from.
pub const fn set_texture_image(format: Format, size: Size, width: u32, address: u32) -> Command {
    image(op::SET_TEXTURE_IMAGE, format, size, width, address)
}

/// Sets the depth buffer, which is as wide as the colour image and 16 bits a pixel.
pub const fn set_depth_image(address: u32) -> Command {
    Command(head(op::SET_DEPTH_IMAGE) | (address as u64 & ADDRESS_MASK))
}

/// The field an interlaced scissor keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// Every line is drawn.
    Both,
    /// Only the even lines.
    Even,
    /// Only the odd lines.
    Odd,
}

/// Keeps drawing to the rectangle from (`x0`, `y0`) up to but not including (`x1`, `y1`).
pub const fn set_scissor(x0: u32, y0: u32, x1: u32, y1: u32, lines: Field) -> Command {
    let interlace = match lines {
        Field::Both => 0,
        Field::Even => 2,
        Field::Odd => 3,
    };
    Command(head(op::SET_SCISSOR) | field(x0, 12, 44) | field(y0, 12, 32) | field(interlace, 2, 24) | field(x1, 12, 12) | field(y1, 12, 0))
}

/// Fills the rectangle from (`x0`, `y0`) to (`x1`, `y1`). In the fill and copy modes the far
/// corner's pixel is part of it; in the other modes it is not.
pub const fn fill_rectangle(x0: u32, y0: u32, x1: u32, y1: u32) -> Command {
    Command(head(op::FILL_RECTANGLE) | field(x1, 12, 44) | field(y1, 12, 32) | field(x0, 12, 12) | field(y0, 12, 0))
}

/// Where a textured rectangle starts in its texture and how it steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Texel {
    /// The texture coordinates at the near corner, five bits of fraction.
    pub s: i16,
    pub t: i16,
    /// The steps a screen pixel, ten bits of fraction. The copy mode moves four pixels a step,
    /// so its horizontal step is four.
    pub ds: i16,
    pub dt: i16,
}

impl Texel {
    /// From the texture's corner, one texel a pixel.
    pub const ONE_TO_ONE: Self = Self { s: 0, t: 0, ds: 1 << 10, dt: 1 << 10 };
}

const fn rectangle(op: u8, tile: u8, corners: [u32; 4], texel: Texel) -> [Command; 2] {
    let [x0, y0, x1, y1] = corners;
    let first = head(op) | field(x1, 12, 44) | field(y1, 12, 32) | field(tile as u32, 3, 24) | field(x0, 12, 12) | field(y0, 12, 0);
    let second =
        field(texel.s as u32, 16, 48) | field(texel.t as u32, 16, 32) | field(texel.ds as u32, 16, 16) | field(texel.dt as u32, 16, 0);
    [Command(first), Command(second)]
}

/// Draws `tile` over the rectangle from (`x0`, `y0`) to (`x1`, `y1`). Two words.
pub const fn texture_rectangle(tile: u8, x0: u32, y0: u32, x1: u32, y1: u32, texel: Texel) -> [Command; 2] {
    rectangle(op::TEXTURE_RECTANGLE, tile, [x0, y0, x1, y1], texel)
}

/// The same with the texture's axes swapped. Two words.
pub const fn texture_rectangle_flip(tile: u8, x0: u32, y0: u32, x1: u32, y1: u32, texel: Texel) -> [Command; 2] {
    rectangle(op::TEXTURE_RECTANGLE_FLIP, tile, [x0, y0, x1, y1], texel)
}

/// Sets the fill mode's colour: 32 bits, which a 16-bit image takes as two pixels side by side.
pub const fn set_fill_colour(colour: u32) -> Command {
    Command(head(op::SET_FILL_COLOUR) | colour as u64)
}

/// A 16-bit pixel: five bits each of red, green and blue, and one of alpha.
pub const fn pixel16(red: u8, green: u8, blue: u8, alpha: bool) -> u16 {
    ((red as u16 >> 3) << 11) | ((green as u16 >> 3) << 6) | ((blue as u16 >> 3) << 1) | alpha as u16
}

/// The fill colour that fills a 16-bit image with `pixel`.
pub const fn fill16(pixel: u16) -> u32 {
    ((pixel as u32) << 16) | pixel as u32
}

/// Sets the fog's colour: red, green, blue and alpha, a byte each.
pub const fn set_fog_colour(rgba: u32) -> Command {
    Command(head(op::SET_FOG_COLOUR) | rgba as u64)
}

/// Sets the blender's colour.
pub const fn set_blend_colour(rgba: u32) -> Command {
    Command(head(op::SET_BLEND_COLOUR) | rgba as u64)
}

/// Sets the environment's colour.
pub const fn set_environment_colour(rgba: u32) -> Command {
    Command(head(op::SET_ENVIRONMENT_COLOUR) | rgba as u64)
}

/// Sets the primitive's colour, with the lowest level of detail (five bits) and the level's
/// fraction (eight bits) the combiner may use.
pub const fn set_primitive_colour(min_level: u8, fraction: u8, rgba: u32) -> Command {
    Command(head(op::SET_PRIMITIVE_COLOUR) | field(min_level as u32, 5, 40) | field(fraction as u32, 8, 32) | rgba as u64)
}

/// Sets the depth and its slope for primitives that carry none.
pub const fn set_primitive_depth(depth: u16, slope: u16) -> Command {
    Command(head(op::SET_PRIMITIVE_DEPTH) | field(depth as u32, 16, 16) | slope as u64)
}

/// Waits for everything drawn and raises the RDP's interrupt: the end of a frame's list.
pub const fn sync_full() -> Command {
    Command(head(op::SYNC_FULL))
}

/// Waits for the pipeline to drain: before a change of modes.
pub const fn sync_pipe() -> Command {
    Command(head(op::SYNC_PIPE))
}

/// Waits for a load to end: before the next load.
pub const fn sync_load() -> Command {
    Command(head(op::SYNC_LOAD))
}

/// Waits for the tiles: before a tile changes.
pub const fn sync_tile() -> Command {
    Command(head(op::SYNC_TILE))
}

/// How the pipeline runs a pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cycle {
    /// One pass of the combiner and the blender.
    One = 0,
    /// Two passes.
    Two = 1,
    /// Texels are copied as they are, four a step.
    Copy = 2,
    /// The fill colour is written, and nothing else is looked at.
    Fill = 3,
}

flags! {
    /// The other modes: 56 bits that set the whole pipeline.
    Modes: u64 {
        /// Turns on alpha compare.
        ALPHA_COMPARE = 1 << 0;
        /// Alpha compare is against a dithered value, not the blend colour's alpha.
        DITHER_ALPHA = 1 << 1;
        /// The depth comes from the primitive depth, not from each pixel.
        DEPTH_FROM_PRIMITIVE = 1 << 2;
        /// Antialiases edges.
        ANTIALIAS = 1 << 3;
        /// Compares against the depth buffer.
        DEPTH_COMPARE = 1 << 4;
        /// Writes the depth buffer.
        DEPTH_UPDATE = 1 << 5;
        /// Reads the colour image, which blending with it needs.
        IMAGE_READ = 1 << 6;
        /// Writes colour only where the coverage overflows.
        COLOUR_ON_COVERAGE = 1 << 7;
        /// What is done with the coverage: two bits.
        COVERAGE_DESTINATION = 0x3 << 8;
        /// The depth mode: opaque, interpenetrating, transparent or decal. Two bits.
        DEPTH_MODE = 0x3 << 10;
        /// Multiplies the coverage by the alpha.
        COVERAGE_TIMES_ALPHA = 1 << 12;
        /// Uses the coverage as the alpha.
        ALPHA_FROM_COVERAGE = 1 << 13;
        /// Blends every pixel, not only the edges.
        FORCE_BLEND = 1 << 14;
        /// The blender's eight inputs, two bits each, both cycles.
        BLENDER = 0xffff << 16;
        /// How the alpha is dithered: two bits, three for none.
        ALPHA_DITHER = 0x3 << 36;
        /// How the colour is dithered: two bits, three for none.
        COLOUR_DITHER = 0x3 << 38;
        /// Turns on the colour key.
        KEY = 1 << 40;
        /// The second cycle's texel is colour converted.
        CONVERT_ONE = 1 << 41;
        /// The second cycle filters its texel.
        FILTER_1 = 1 << 42;
        /// The first cycle filters its texel.
        FILTER_0 = 1 << 43;
        /// Averages the middle of four texels.
        MID_TEXEL = 1 << 44;
        /// Samples four texels, not one.
        SAMPLE_FOUR = 1 << 45;
        /// The palette holds intensity and alpha, not colour.
        PALETTE_INTENSITY = 1 << 46;
        /// Texels go through the palette.
        PALETTE = 1 << 47;
        /// Picks a level of detail for each pixel.
        LEVEL_OF_DETAIL = 1 << 48;
        /// Sharpens with the level of detail.
        SHARPEN = 1 << 49;
        /// Adds a detail texture.
        DETAIL = 1 << 50;
        /// Corrects texture coordinates for perspective.
        PERSPECTIVE = 1 << 51;
        /// The cycle type: two bits, see [`Cycle`].
        CYCLE = 0x3 << 52;
        /// Each primitive is drawn whole before the next starts.
        ATOMIC = 1 << 55;
    }
}

impl Modes {
    /// The modes of a cycle type and nothing else.
    pub const fn cycle(cycle: Cycle) -> Self {
        Self((cycle as u64) << 52)
    }

    /// The blender's sixteen bits as a word of their own.
    pub const fn blender(bits: u16) -> Self {
        Self((bits as u64) << 16)
    }
}

/// Sets the other modes.
pub const fn set_other_modes(modes: Modes) -> Command {
    Command(head(op::SET_OTHER_MODES) | (modes.0 & 0x00ff_ffff_ffff_ffff))
}

/// One of the combiner's four sums, `(a - b) * c + d`, each an input's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mix {
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub d: u8,
}

/// The colour combiner's inputs: a sum for colour and one for alpha, in each of the two cycles.
/// The one-cycle mode uses the second cycle's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Combine {
    pub colour0: Mix,
    pub alpha0: Mix,
    pub colour1: Mix,
    pub alpha1: Mix,
}

/// Sets the colour combiner.
pub const fn set_combine(combine: Combine) -> Command {
    let Combine { colour0, alpha0, colour1, alpha1 } = combine;
    Command(
        head(op::SET_COMBINE)
            | field(colour0.a as u32, 4, 52)
            | field(colour0.c as u32, 5, 47)
            | field(alpha0.a as u32, 3, 44)
            | field(alpha0.c as u32, 3, 41)
            | field(colour1.a as u32, 4, 37)
            | field(colour1.c as u32, 5, 32)
            | field(colour0.b as u32, 4, 28)
            | field(colour1.b as u32, 4, 24)
            | field(alpha1.a as u32, 3, 21)
            | field(alpha1.c as u32, 3, 18)
            | field(colour0.d as u32, 3, 15)
            | field(alpha0.b as u32, 3, 12)
            | field(alpha0.d as u32, 3, 9)
            | field(colour1.d as u32, 3, 6)
            | field(alpha1.b as u32, 3, 3)
            | field(alpha1.d as u32, 3, 0),
    )
}

/// How a tile's coordinate behaves past its edge on one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Wrap {
    /// The coordinate stops at the edge.
    pub clamp: bool,
    /// Every second repeat is mirrored.
    pub mirror: bool,
    /// The power of two the coordinate wraps at; zero for no wrap.
    pub mask: u8,
    /// A shift of the coordinate, for the levels of detail.
    pub shift: u8,
}

/// A tile: how a texture lies in the texture memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    /// Which of the eight tiles.
    pub tile: u8,
    pub format: Format,
    pub size: Size,
    /// The length of a row in the texture memory, in words of eight bytes.
    pub line: u16,
    /// Where the texture starts in the texture memory, in words of eight bytes.
    pub address: u16,
    /// Which sixteen entries of the palette a 4-bit index uses.
    pub palette: u8,
    /// Along a row.
    pub s: Wrap,
    /// Down the rows.
    pub t: Wrap,
}

/// Describes a tile.
pub const fn set_tile(tile: Tile) -> Command {
    Command(
        head(op::SET_TILE)
            | field(tile.format as u32, 3, 53)
            | field(tile.size as u32, 2, 51)
            | field(tile.line as u32, 9, 41)
            | field(tile.address as u32, 9, 32)
            | field(tile.tile as u32, 3, 24)
            | field(tile.palette as u32, 4, 20)
            | field(tile.t.clamp as u32, 1, 19)
            | field(tile.t.mirror as u32, 1, 18)
            | field(tile.t.mask as u32, 4, 14)
            | field(tile.t.shift as u32, 4, 10)
            | field(tile.s.clamp as u32, 1, 9)
            | field(tile.s.mirror as u32, 1, 8)
            | field(tile.s.mask as u32, 4, 4)
            | field(tile.s.shift as u32, 4, 0),
    )
}

const fn tile_corners(op: u8, tile: u8, corners: [u32; 4]) -> Command {
    let [s0, t0, s1, t1] = corners;
    Command(head(op) | field(s0, 12, 44) | field(t0, 12, 32) | field(tile as u32, 3, 24) | field(s1, 12, 12) | field(t1, 12, 0))
}

/// Sets the part of a tile that is used, from (`s0`, `t0`) to (`s1`, `t1`), two bits of
/// fraction.
pub const fn set_tile_size(tile: u8, s0: u32, t0: u32, s1: u32, t1: u32) -> Command {
    tile_corners(op::SET_TILE_SIZE, tile, [s0, t0, s1, t1])
}

/// Loads the rectangle from (`s0`, `t0`) to (`s1`, `t1`) of the texture image into a tile, two
/// bits of fraction.
pub const fn load_tile(tile: u8, s0: u32, t0: u32, s1: u32, t1: u32) -> Command {
    tile_corners(op::LOAD_TILE, tile, [s0, t0, s1, t1])
}

/// Loads the palette entries `first` to `last` for a tile.
pub const fn load_palette(tile: u8, first: u32, last: u32) -> Command {
    tile_corners(op::LOAD_PALETTE, tile, [first << 2, 0, last << 2, 0])
}

/// Loads a texture into a tile as one run of texels, from texel `s0` of row `t0` to texel
/// `last`, counted from the start. `step` is what [`block_step`] gives for the texture's width.
pub const fn load_block(tile: u8, s0: u32, t0: u32, last: u32, step: u32) -> Command {
    tile_corners(op::LOAD_BLOCK, tile, [s0, t0, last, step])
}

/// The step of a block load: how far down a row one word of eight bytes moves, with eleven bits
/// of fraction, for a texture `width` texels wide.
pub const fn block_step(width: u32, size: Size) -> u32 {
    let words = (width * size.bits()).div_ceil(64);
    let words = if words == 0 { 1 } else { words };
    2048u32.div_ceil(words)
}

/// What a triangle carries besides its edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Triangle {
    /// A colour at each corner: eight more words.
    pub shade: bool,
    /// Texture coordinates: eight more words.
    pub texture: bool,
    /// A depth: two more words.
    pub depth: bool,
}

impl Triangle {
    /// The triangle a command number stands for.
    pub const fn from_op(op: u8) -> Self {
        Self { shade: op & 4 != 0, texture: op & 2 != 0, depth: op & 1 != 0 }
    }

    /// The command's number.
    pub const fn op(self) -> u8 {
        op::TRIANGLE | ((self.shade as u8) << 2) | ((self.texture as u8) << 1) | self.depth as u8
    }

    /// How many words the whole command is: the header, three edges, and what it carries.
    pub const fn words(self) -> usize {
        4 + if self.shade { 8 } else { 0 } + if self.texture { 8 } else { 0 } + if self.depth { 2 } else { 0 }
    }

    /// The first word. `left` says the long edge is on the left; `levels` is the count of
    /// levels of detail less one; the three heights are the low, middle and high corners' lines,
    /// two bits of fraction, signed.
    pub const fn header(self, left: bool, levels: u8, tile: u8, low: i32, middle: i32, high: i32) -> Command {
        Command(
            head(self.op())
                | field(left as u32, 1, 55)
                | field(levels as u32, 3, 51)
                | field(tile as u32, 3, 48)
                | field(low as u32, 14, 32)
                | field(middle as u32, 14, 16)
                | field(high as u32, 14, 0),
        )
    }
}

/// One of a triangle's three edge words, in the order low, high, middle: where the edge is on
/// its first line and how far it moves a line, both with sixteen bits of fraction.
pub const fn edge(x: i32, slope: i32) -> Command {
    Command(((x as u32 as u64) << 32) | slope as u32 as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_s_commands_pack_to_their_words() {
        assert_eq!(set_colour_image(Format::Rgba, Size::Bits16, 320, 0x8010_0000).0, 0x3f10_013f_0010_0000);
        assert_eq!(set_depth_image(0x0020_0000).0, 0x3e00_0000_0020_0000);
        assert_eq!(set_scissor(0, 0, px(320), px(240), Field::Both).0, 0x2d00_0000_0050_03c0);
        assert_eq!(set_scissor(px(1), px(2), px(3), px(4), Field::Odd).0, 0x2d00_4008_0300_c010);
        assert_eq!(set_other_modes(Modes::cycle(Cycle::Fill)).0, 0x2f30_0000_0000_0000);
        assert_eq!(set_fill_colour(0xffff_ffff).0, 0x3700_0000_ffff_ffff);
        assert_eq!(fill_rectangle(0, 0, px(319), px(239)).0, 0x364f_c3bc_0000_0000);
        assert_eq!(sync_full().0, 0x2900_0000_0000_0000);
        assert_eq!([sync_load().op(), sync_pipe().op(), sync_tile().op()], [0x26, 0x27, 0x28]);
    }

    #[test]
    fn a_16_bit_pixel_fills_as_two_side_by_side() {
        assert_eq!(pixel16(0xff, 0, 0, true), 0xf801);
        assert_eq!(pixel16(0, 0xff, 0xff, false), 0x07fe);
        assert_eq!(fill16(0xf801), 0xf801_f801);
    }

    #[test]
    fn a_textured_rectangle_is_two_words() {
        let [first, second] = texture_rectangle(0, 0, 0, px(32), px(32), Texel::ONE_TO_ONE);
        assert_eq!((first.0, second.0), (0x2408_0080_0000_0000, 0x0000_0000_0400_0400));
        let texel = Texel { s: -32, t: 64, ds: 4 << 10, dt: 1 << 10 };
        let [first, second] = texture_rectangle_flip(3, px(8), px(4), px(16), px(12), texel);
        assert_eq!((first.0, second.0), (0x2504_0030_0302_0010, 0xffe0_0040_1000_0400));
        assert_eq!(first.words(), 2);
    }

    #[test]
    fn a_texture_s_commands_pack_to_their_words() {
        assert_eq!(set_texture_image(Format::Rgba, Size::Bits16, 1, 0x0030_0000).0, 0x3d10_0000_0030_0000);
        let tile = Tile {
            tile: 0,
            format: Format::Rgba,
            size: Size::Bits16,
            line: 8,
            address: 0,
            palette: 0,
            s: Wrap::default(),
            t: Wrap::default(),
        };
        assert_eq!(set_tile(tile).0, 0x3510_1000_0000_0000);
        let wrapped = Tile {
            tile: 2,
            format: Format::Index,
            size: Size::Bits4,
            line: 2,
            address: 0x100,
            palette: 5,
            s: Wrap { clamp: true, mirror: false, mask: 5, shift: 1 },
            t: Wrap { clamp: false, mirror: true, mask: 6, shift: 0 },
        };
        assert_eq!(set_tile(wrapped).0, 0x3540_0500_0255_8251);
        assert_eq!(block_step(32, Size::Bits16), 256);
        assert_eq!(block_step(48, Size::Bits4), 683);
        assert_eq!(load_block(7, 0, 0, 1023, block_step(32, Size::Bits16)).0, 0x3300_0000_073f_f100);
        assert_eq!(load_tile(0, 0, 0, px(31), px(31)).0, 0x3400_0000_0007_c07c);
        assert_eq!(set_tile_size(1, 0, 0, px(31), px(15)).0, 0x3200_0000_0107_c03c);
        assert_eq!(load_palette(7, 0, 255).0, 0x3000_0000_073f_c000);
    }

    #[test]
    fn the_colours_and_the_combiner_pack_to_their_words() {
        assert_eq!(set_blend_colour(0x1122_3344).0, 0x3900_0000_1122_3344);
        assert_eq!(set_fog_colour(1).op(), 0x38);
        assert_eq!(set_environment_colour(1).op(), 0x3b);
        assert_eq!(set_primitive_colour(1, 0x80, 0xff00_00ff).0, 0x3a00_0180_ff00_00ff);
        assert_eq!(set_primitive_depth(0x7fff, 2).0, 0x2e00_0000_7fff_0002);
        let all = Mix { a: 0xff, b: 0xff, c: 0xff, d: 0xff };
        assert_eq!(set_combine(Combine { colour0: all, alpha0: all, colour1: all, alpha1: all }).0, 0x3cff_ffff_ffff_ffff);
        let first = Combine { colour0: Mix { a: 1, b: 2, c: 3, d: 4 }, ..Combine::default() };
        assert_eq!(set_combine(first).0, 0x3c11_8000_2002_0000);
    }

    #[test]
    fn a_triangle_s_number_and_length_follow_what_it_carries() {
        let lengths: [usize; 8] = core::array::from_fn(|op| words(0x08 + op as u8));
        assert_eq!(lengths, [4, 6, 12, 14, 12, 14, 20, 22]);
        let shaded = Triangle { shade: true, ..Triangle::default() };
        assert_eq!((shaded.op(), shaded.words()), (0x0c, 12));
        assert_eq!(Triangle::from_op(0x0f), Triangle { shade: true, texture: true, depth: true });
        assert_eq!(shaded.header(true, 0, 0, 400, 200, 40).0, 0x0c80_0190_00c8_0028);
        assert_eq!(Triangle::default().header(false, 7, 7, -4, -8, -12).0, 0x083f_3ffc_3ff8_3ff4);
        assert_eq!(edge(100 << 16, -(1 << 15)).0, 0x0064_0000_ffff_8000);
    }

    #[test]
    fn the_modes_sit_where_the_pipeline_reads_them() {
        let modes = Modes::cycle(Cycle::One) | Modes::ANTIALIAS | Modes::DEPTH_COMPARE | Modes::DEPTH_UPDATE | Modes::blender(0x0050);
        assert_eq!(set_other_modes(modes).0, 0x2f00_0000_0050_0038);
        assert_eq!(Modes::cycle(Cycle::Copy).0, Modes::CYCLE.0 & (2 << 52));
        assert_eq!(set_other_modes(Modes(u64::MAX)).0, 0x2fff_ffff_ffff_ffff);
    }
}
