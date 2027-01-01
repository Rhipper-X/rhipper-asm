//! The graphics FIFO's command stream: the commands that load the graphics processor's three
//! sets of registers, and the ones that draw.
//!
//! Everything is written to one address, [`crate::map::FIFO`], a byte, two or four at a time.
//! A command is one byte, then what it takes. The three sets of registers:
//!
//! - BP, the rasterizer's and the pixel pipeline's: a load is one word of 32 bits, the
//!   register's number in its top byte. [`bp`] builds those words.
//! - CP, the vertex format's: a load is the register's number and a word. [`cp`] builds the
//!   words.
//! - XF, the transform unit's: a load is a count, an address and that many words. [`xf`] has
//!   the addresses and builds the words of a viewport and a projection.
//!
//! A draw command names a primitive and one of eight vertex formats and is followed by a count
//! and the vertices, each laid out as the vertex descriptor and that format say.
//!
//! The registers of textures, of indirect texturing, of fog and of lights are not here.

use crate::bus::Bus;
use crate::map::FIFO;

/// The command: nothing.
pub const NOP: u8 = 0x00;
/// The command: load a CP register.
pub const LOAD_CP: u8 = 0x08;
/// The command: load XF registers.
pub const LOAD_XF: u8 = 0x10;
/// The command: run a display list.
pub const CALL_LIST: u8 = 0x40;
/// The command: forget the vertices kept for indexed drawing.
pub const INVALIDATE_VERTEX_CACHE: u8 = 0x48;
/// The command: load a BP register.
pub const LOAD_BP: u8 = 0x61;

/// What a draw command draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primitive {
    /// Four vertices a shape.
    Quads = 0x80,
    /// Three vertices a triangle.
    Triangles = 0x90,
    /// A strip: each vertex after the second makes a triangle with the two before it.
    TriangleStrip = 0x98,
    /// A fan: each vertex after the second makes a triangle with the first and the one before.
    TriangleFan = 0xa0,
    /// Two vertices a line.
    Lines = 0xa8,
    /// A line through every vertex.
    LineStrip = 0xb0,
    /// A point a vertex.
    Points = 0xb8,
}

/// Loads a BP register from a word of [`bp`].
pub fn load_bp(bus: &mut impl Bus, word: u32) {
    bus.write8(FIFO, LOAD_BP);
    bus.write32(FIFO, word);
}

/// Loads CP register `register`.
pub fn load_cp(bus: &mut impl Bus, register: u8, value: u32) {
    bus.write8(FIFO, LOAD_CP);
    bus.write8(FIFO, register);
    bus.write32(FIFO, value);
}

/// Loads the XF registers from `address` on with `words`, one to sixteen of them.
pub fn load_xf(bus: &mut impl Bus, address: u16, words: &[u32]) {
    let words = &words[..words.len().min(16)];
    if words.is_empty() {
        return;
    }
    bus.write8(FIFO, LOAD_XF);
    bus.write16(FIFO, words.len() as u16 - 1);
    bus.write16(FIFO, address);
    for word in words {
        bus.write32(FIFO, *word);
    }
}

/// Starts a draw of `count` vertices in vertex format `format`, 0 to 7. The vertices follow,
/// written to the FIFO by the caller.
pub fn begin(bus: &mut impl Bus, primitive: Primitive, format: u8, count: u16) {
    bus.write8(FIFO, primitive as u8 | format & 7);
    bus.write16(FIFO, count);
}

/// Runs the display list of `bytes` bytes at the physical address `address`, both multiples of
/// 32.
pub fn call_list(bus: &mut impl Bus, address: u32, bytes: u32) {
    bus.write8(FIFO, CALL_LIST);
    bus.write32(FIFO, address);
    bus.write32(FIFO, bytes);
}

/// Fills the write-gather pipe up with nothing, so that what was written before goes out.
pub fn flush(bus: &mut impl Bus) {
    for _ in 0..8 {
        bus.write32(FIFO, 0);
    }
}

/// When a depth or an alpha test passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    /// Never.
    Never = 0,
    /// When less.
    Less = 1,
    /// When equal.
    Equal = 2,
    /// When less or equal.
    LessEqual = 3,
    /// When greater.
    Greater = 4,
    /// When not equal.
    NotEqual = 5,
    /// When greater or equal.
    GreaterEqual = 6,
    /// Always.
    Always = 7,
}

/// The words that load BP registers.
pub mod bp {
    use super::Compare;

    /// The general mode.
    pub const GEN_MODE: u32 = 0x00;
    /// The scissor's upper left corner; its lower right follows.
    pub const SCISSOR: u32 = 0x20;
    /// The first of the eight registers that say what each pair of TEV stages reads.
    pub const TEV_ORDER: u32 = 0x28;
    /// The depth mode.
    pub const Z_MODE: u32 = 0x40;
    /// The blend mode.
    pub const BLEND_MODE: u32 = 0x41;
    /// The constant alpha.
    pub const CONSTANT_ALPHA: u32 = 0x42;
    /// The pixel format.
    pub const PIXEL_FORMAT: u32 = 0x43;
    /// The draw-done command.
    pub const DRAW_DONE: u32 = 0x45;
    /// The token.
    pub const TOKEN: u32 = 0x47;
    /// The upper left corner of what a copy reads; its size follows.
    pub const COPY_SOURCE: u32 = 0x49;
    /// The address a copy writes to.
    pub const COPY_DESTINATION: u32 = 0x4b;
    /// The stride of what a copy writes.
    pub const COPY_STRIDE: u32 = 0x4d;
    /// The vertical scale of a copy.
    pub const COPY_SCALE: u32 = 0x4e;
    /// The alpha and red a copy clears to; the green and blue, then the depth, follow.
    pub const CLEAR_COLOUR: u32 = 0x4f;
    /// The copy itself: a load of this register starts one.
    pub const COPY: u32 = 0x52;
    /// The scissor's offset.
    pub const SCISSOR_OFFSET: u32 = 0x59;
    /// The first TEV stage's colour combiner; its alpha combiner follows, then the other
    /// fifteen stages' pairs.
    pub const TEV_COLOUR: u32 = 0xc0;
    /// The alpha test.
    pub const ALPHA_TEST: u32 = 0xf3;
    /// The mask of the next load: only its set bits are changed.
    pub const MASK: u32 = 0xfe;

    /// A load of `register` with the 24 bits of `value`.
    pub const fn word(register: u32, value: u32) -> u32 {
        register << 24 | value & 0x00ff_ffff
    }

    /// Which faces are not drawn.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Cull {
        /// Every face is drawn.
        None = 0,
        /// The faces turned away.
        Back = 1,
        /// The faces turned towards the viewer.
        Front = 2,
        /// Every face.
        All = 3,
    }

    /// The general mode: how many texture coordinates and colours the transform unit makes,
    /// how many TEV stages run, one to sixteen, and which faces are culled.
    pub const fn gen_mode(texture_coordinates: u32, colours: u32, stages: u32, cull: Cull) -> u32 {
        word(GEN_MODE, texture_coordinates & 15 | (colours & 3) << 4 | (stages.saturating_sub(1) & 15) << 10 | (cull as u32) << 14)
    }

    /// The scissor's two registers: nothing is drawn outside the rectangle.
    pub const fn scissor(left: u32, top: u32, width: u32, height: u32) -> [u32; 2] {
        [word(SCISSOR, (top + 342) | (left + 342) << 12), word(SCISSOR + 1, (top + height + 341) | (left + width + 341) << 12)]
    }

    /// The depth mode: whether depth is tested, when the test passes, and whether a pixel
    /// drawn writes its depth.
    pub const fn z_mode(test: bool, compare: Compare, write: bool) -> u32 {
        word(Z_MODE, test as u32 | (compare as u32) << 1 | (write as u32) << 4)
    }

    /// A factor of the blend.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Factor {
        /// Zero.
        Zero = 0,
        /// One.
        One = 1,
        /// The other side's colour: the pixel's for the destination, the frame buffer's for the
        /// source.
        OtherColour = 2,
        /// One less the other side's colour.
        InverseOtherColour = 3,
        /// The pixel's alpha.
        SourceAlpha = 4,
        /// One less the pixel's alpha.
        InverseSourceAlpha = 5,
        /// The frame buffer's alpha.
        DestinationAlpha = 6,
        /// One less the frame buffer's alpha.
        InverseDestinationAlpha = 7,
    }

    /// The blend mode.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Blend {
        /// The pixel times `source` is added to the frame buffer times `destination`.
        pub blend: bool,
        /// The pixel is subtracted from the frame buffer instead.
        pub subtract: bool,
        /// The pixel is dithered.
        pub dither: bool,
        /// The colour is written.
        pub colour: bool,
        /// The alpha is written.
        pub alpha: bool,
        /// The pixel's factor.
        pub source: Factor,
        /// The frame buffer's factor.
        pub destination: Factor,
    }

    impl Blend {
        /// The pixel replaces what is there, colour and alpha.
        pub const REPLACE: Self = Self {
            blend: false,
            subtract: false,
            dither: false,
            colour: true,
            alpha: true,
            source: Factor::One,
            destination: Factor::Zero,
        };

        /// The register's word.
        pub const fn word(&self) -> u32 {
            word(
                BLEND_MODE,
                self.blend as u32
                    | (self.dither as u32) << 2
                    | (self.colour as u32) << 3
                    | (self.alpha as u32) << 4
                    | (self.destination as u32) << 5
                    | (self.source as u32) << 8
                    | (self.subtract as u32) << 11,
            )
        }
    }

    /// How the embedded frame buffer stores a pixel.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PixelFormat {
        /// Eight bits each of red, green and blue, and 24 of depth.
        Rgb8Z24 = 0,
        /// Six bits each of red, green, blue and alpha, and 24 of depth.
        Rgba6Z24 = 1,
        /// Five, six and five bits of colour and 16 of depth, for antialiasing.
        Rgb565Z16 = 2,
    }

    /// The pixel format, with depth tested after texturing.
    pub const fn pixel_format(format: PixelFormat) -> u32 {
        word(PIXEL_FORMAT, format as u32)
    }

    /// The draw-done command: the pixel engine says so when everything before it is drawn.
    pub const fn draw_done() -> u32 {
        word(DRAW_DONE, 2)
    }

    /// The two registers of what a copy reads from the embedded frame buffer.
    pub const fn copy_source(left: u32, top: u32, width: u32, height: u32) -> [u32; 2] {
        [word(COPY_SOURCE, left & 0x3ff | (top & 0x3ff) << 10), word(COPY_SOURCE + 1, (width - 1) & 0x3ff | ((height - 1) & 0x3ff) << 10)]
    }

    /// Where a copy writes: a physical address, a multiple of 32.
    pub const fn copy_destination(address: u32) -> u32 {
        word(COPY_DESTINATION, address >> 5)
    }

    /// The stride of a copy to an external frame buffer `width` pixels across.
    pub const fn copy_stride(width: u32) -> u32 {
        word(COPY_STRIDE, width >> 4)
    }

    /// The vertical scale of a copy, in 256ths of the lines read for each line written: 256
    /// copies line for line.
    pub const fn copy_scale(scale: u32) -> u32 {
        word(COPY_SCALE, scale & 0x1ff)
    }

    /// The three registers of what a copy clears the embedded frame buffer to.
    pub const fn clear(red: u8, green: u8, blue: u8, alpha: u8, depth: u32) -> [u32; 3] {
        [
            word(CLEAR_COLOUR, (alpha as u32) << 8 | red as u32),
            word(CLEAR_COLOUR + 1, (green as u32) << 8 | blue as u32),
            word(CLEAR_COLOUR + 2, depth),
        ]
    }

    /// The copy of the embedded frame buffer to the external one, clamped at the top and the
    /// bottom, and whether the embedded one is cleared after.
    pub const fn copy_to_display(clear: bool) -> u32 {
        word(COPY, 0x4003 | (clear as u32) << 11)
    }

    /// An input of a TEV stage's colour combiner.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ColourInput {
        /// The last stage's colour.
        Previous = 0,
        /// The last stage's alpha.
        PreviousAlpha = 1,
        /// The texture's colour.
        Texture = 8,
        /// The texture's alpha.
        TextureAlpha = 9,
        /// The rasterized colour: the vertex's, lit or not.
        Rasterized = 10,
        /// The rasterized alpha.
        RasterizedAlpha = 11,
        /// One.
        One = 12,
        /// A half.
        Half = 13,
        /// The stage's constant.
        Constant = 14,
        /// Zero.
        Zero = 15,
    }

    /// An input of a TEV stage's alpha combiner.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum AlphaInput {
        /// The last stage's alpha.
        Previous = 0,
        /// The texture's alpha.
        Texture = 4,
        /// The rasterized alpha.
        Rasterized = 5,
        /// The stage's constant.
        Constant = 6,
        /// Zero.
        Zero = 7,
    }

    /// The colour combiner of TEV stage `stage`: the result is `d + (a * (1 - c) + b * c)`,
    /// clamped, into the register the next stage reads as the previous one.
    pub const fn tev_colour(stage: u32, a: ColourInput, b: ColourInput, c: ColourInput, d: ColourInput) -> u32 {
        word(TEV_COLOUR + 2 * (stage & 15), d as u32 | (c as u32) << 4 | (b as u32) << 8 | (a as u32) << 12 | 1 << 19)
    }

    /// The alpha combiner of TEV stage `stage`, as [`tev_colour`].
    pub const fn tev_alpha(stage: u32, a: AlphaInput, b: AlphaInput, c: AlphaInput, d: AlphaInput) -> u32 {
        word(TEV_COLOUR + 1 + 2 * (stage & 15), (d as u32) << 4 | (c as u32) << 7 | (b as u32) << 10 | (a as u32) << 13 | 1 << 19)
    }

    /// What one TEV stage reads: a texture and the coordinates for it, or no texture, and which
    /// rasterized colour.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Order {
        /// The texture, 0 to 7, and the texture coordinates, 0 to 7.
        pub texture: Option<(u32, u32)>,
        /// The rasterized colour: 0 or 1 for the two colour channels, 7 for none.
        pub colour: u32,
    }

    impl Order {
        /// The stage's twelve bits.
        const fn bits(&self) -> u32 {
            let texture = match self.texture {
                Some((map, coordinates)) => map & 7 | (coordinates & 7) << 3 | 1 << 6,
                None => 0,
            };
            texture | (self.colour & 7) << 7
        }
    }

    /// What TEV stages `2 * pair` and `2 * pair + 1` read.
    pub const fn tev_order(pair: u32, even: &Order, odd: &Order) -> u32 {
        word(TEV_ORDER + (pair & 7), even.bits() | odd.bits() << 12)
    }

    /// The alpha test: a pixel is drawn when its alpha passes both compares.
    pub const fn alpha_test(first: Compare, first_reference: u8, second: Compare, second_reference: u8) -> u32 {
        word(ALPHA_TEST, first_reference as u32 | (second_reference as u32) << 8 | (first as u32) << 16 | (second as u32) << 19)
    }
}

/// The words of the CP registers: the vertex descriptor and the vertex formats.
pub mod cp {
    /// The matrix indices of the position and the first four texture coordinates.
    pub const MATRIX_INDEX_A: u8 = 0x30;
    /// The matrix indices of the last four texture coordinates.
    pub const MATRIX_INDEX_B: u8 = 0x40;
    /// The vertex descriptor's low word.
    pub const DESCRIPTOR_LOW: u8 = 0x50;
    /// The vertex descriptor's high word.
    pub const DESCRIPTOR_HIGH: u8 = 0x60;
    /// The first word of vertex format 0; formats 1 to 7 follow.
    pub const FORMAT_A: u8 = 0x70;
    /// The second word of vertex format 0.
    pub const FORMAT_B: u8 = 0x80;
    /// The third word of vertex format 0.
    pub const FORMAT_C: u8 = 0x90;
    /// The address of the array of positions; the arrays of normals, the two colours and the
    /// eight texture coordinates follow.
    pub const ARRAY_BASE: u8 = 0xa0;
    /// The stride of the array of positions; the others follow.
    pub const ARRAY_STRIDE: u8 = 0xb0;

    /// How a vertex brings one of its attributes.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum Source {
        /// Not at all.
        #[default]
        None = 0,
        /// In the vertex itself.
        Direct = 1,
        /// As a byte that indexes the attribute's array.
        Index8 = 2,
        /// As 16 bits that index the attribute's array.
        Index16 = 3,
    }

    /// The vertex descriptor: what every vertex of a draw brings, in this order.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Descriptor {
        /// A byte that picks the position's matrix.
        pub matrix_index: bool,
        /// The position.
        pub position: Source,
        /// The normal.
        pub normal: Source,
        /// The two colours.
        pub colours: [Source; 2],
        /// The eight texture coordinates.
        pub texture_coordinates: [Source; 8],
    }

    impl Descriptor {
        /// The low word.
        pub const fn low(&self) -> u32 {
            self.matrix_index as u32
                | (self.position as u32) << 9
                | (self.normal as u32) << 11
                | (self.colours[0] as u32) << 13
                | (self.colours[1] as u32) << 15
        }

        /// The high word.
        pub const fn high(&self) -> u32 {
            let mut word = 0;
            let mut i = 0;
            while i < 8 {
                word |= (self.texture_coordinates[i] as u32) << (2 * i);
                i += 1;
            }
            word
        }
    }

    /// How a number of a position, a normal or a texture coordinate is stored.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Number {
        /// An unsigned byte.
        U8 = 0,
        /// A signed byte.
        S8 = 1,
        /// An unsigned 16 bits.
        U16 = 2,
        /// A signed 16 bits.
        S16 = 3,
        /// A float.
        F32 = 4,
    }

    /// How a colour is stored.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Colour {
        /// 16 bits: five, six and five.
        Rgb565 = 0,
        /// Three bytes.
        Rgb8 = 1,
        /// Four bytes, the last unused.
        Rgbx8 = 2,
        /// 16 bits: four each with alpha.
        Rgba4 = 3,
        /// Three bytes: six bits each with alpha.
        Rgba6 = 4,
        /// Four bytes with alpha.
        Rgba8 = 5,
    }

    /// The first word of a vertex format: the position, the normal, the two colours and the
    /// first texture coordinates.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Format {
        /// The position has three numbers, not two.
        pub position_xyz: bool,
        /// How the position's numbers are stored, and the bits of fraction in a fixed-point
        /// one.
        pub position: (Number, u32),
        /// How the normal's three numbers are stored.
        pub normal: Number,
        /// How the two colours are stored, and whether each has alpha.
        pub colours: [(Colour, bool); 2],
        /// The first texture coordinates have two numbers, not one.
        pub texture_st: bool,
        /// How the first texture coordinates' numbers are stored, and the bits of fraction.
        pub texture: (Number, u32),
    }

    impl Format {
        /// The word.
        pub const fn word(&self) -> u32 {
            self.position_xyz as u32
                | (self.position.0 as u32) << 1
                | (self.position.1 & 31) << 4
                | (self.normal as u32) << 10
                | (self.colours[0].1 as u32) << 13
                | (self.colours[0].0 as u32) << 14
                | (self.colours[1].1 as u32) << 17
                | (self.colours[1].0 as u32) << 18
                | (self.texture_st as u32) << 21
                | (self.texture.0 as u32) << 22
                | (self.texture.1 & 31) << 25
                // The fractions of byte-sized numbers are used as given.
                | 1 << 30
        }
    }
}

/// The transform unit's registers: their addresses, and the words of a viewport and a
/// projection. The words are floats unless said otherwise.
pub mod xf {
    /// The first of the position matrices' memory: 64 rows of four floats. A matrix is three
    /// rows, and matrix `n` of the matrix index is at row `n`.
    pub const POSITION_MATRICES: u16 = 0x0000;
    /// The normal matrices: 32 rows of three floats.
    pub const NORMAL_MATRICES: u16 = 0x0400;
    /// How many colours the unit makes, a count.
    pub const COLOURS: u16 = 0x1009;
    /// The ambient colour of channel 0, four bytes; channel 1's follows.
    pub const AMBIENT: u16 = 0x100a;
    /// The material colour of channel 0, four bytes; channel 1's follows.
    pub const MATERIAL: u16 = 0x100c;
    /// The control of colour channel 0; channel 1's follows, then the two alpha channels'.
    pub const CHANNEL: u16 = 0x100e;
    /// The matrix indices, as the CP register of the same name.
    pub const MATRIX_INDEX_A: u16 = 0x1018;
    /// The viewport: six floats.
    pub const VIEWPORT: u16 = 0x101a;
    /// The projection: six floats and a kind.
    pub const PROJECTION: u16 = 0x1020;
    /// How many texture coordinates the unit makes, a count.
    pub const TEXTURE_COORDINATES: u16 = 0x103f;

    /// A channel's control: the material colour is the vertex's, not the register's.
    pub const CHANNEL_MATERIAL_FROM_VERTEX: u32 = 1 << 0;
    /// A channel's control: the channel is lit.
    pub const CHANNEL_LIT: u32 = 1 << 1;
    /// A channel's control: the ambient colour is the vertex's, not the register's.
    pub const CHANNEL_AMBIENT_FROM_VERTEX: u32 = 1 << 6;

    /// The six words of the viewport: the rectangle of the screen that clip space maps to, and
    /// the depths of its near and far planes, zero to one.
    pub fn viewport(left: f32, top: f32, width: f32, height: f32, near: f32, far: f32) -> [u32; 6] {
        const DEPTH: f32 = 16_777_215.0;
        [width / 2.0, -height / 2.0, (far - near) * DEPTH, left + width / 2.0 + 342.0, top + height / 2.0 + 342.0, far * DEPTH]
            .map(f32::to_bits)
    }

    /// The seven words of a projection. Of the projection matrix, a perspective one gives the
    /// terms at row and column (0, 0), (0, 2), (1, 1), (1, 2), (2, 2) and (2, 3); an
    /// orthographic one those at (0, 0), (0, 3), (1, 1), (1, 3), (2, 2) and (2, 3).
    pub fn projection(terms: [f32; 6], orthographic: bool) -> [u32; 7] {
        let mut words = [u32::from(orthographic); 7];
        for (word, term) in words.iter_mut().zip(terms) {
            *word = term.to_bits();
        }
        words
    }
}

#[cfg(test)]
mod tests {
    use super::bp::{AlphaInput, Blend, ColourInput, Cull, Factor, Order, PixelFormat};
    use super::cp::{Colour, Descriptor, Format, Number, Source};
    use super::*;
    use crate::fake::{Fake, w8, w16, w32};

    const F: u32 = 0x0c00_8000;

    #[test]
    fn the_loads_are_a_command_byte_and_their_words() {
        let mut bus = Fake::new();
        load_bp(&mut bus, bp::draw_done());
        load_cp(&mut bus, cp::DESCRIPTOR_LOW, 0x200);
        load_xf(&mut bus, xf::COLOURS, &[1]);
        load_xf(&mut bus, 0, &[]);
        assert!(bus.wrote(&[
            w8(F, 0x61),
            w32(F, 0x4500_0002),
            w8(F, 0x08),
            w8(F, 0x50),
            w32(F, 0x200),
            w8(F, 0x10),
            w16(F, 0),
            w16(F, 0x1009),
            w32(F, 1),
        ]));
        bus.clear_log();
        load_xf(&mut bus, xf::POSITION_MATRICES, &[0x3f80_0000; 12]);
        assert_eq!(bus.writes()[..3], [w8(F, 0x10), w16(F, 11), w16(F, 0)]);
        assert_eq!(bus.writes().len(), 15);
    }

    #[test]
    fn a_draw_is_a_primitive_a_format_and_a_count() {
        let mut bus = Fake::new();
        begin(&mut bus, Primitive::Quads, 0, 4);
        begin(&mut bus, Primitive::TriangleStrip, 3, 0x102);
        call_list(&mut bus, 0x0020_0000, 0x40);
        assert!(bus.wrote(&[w8(F, 0x80), w16(F, 4), w8(F, 0x9b), w16(F, 0x102), w8(F, 0x40), w32(F, 0x0020_0000), w32(F, 0x40)]));
        bus.clear_log();
        flush(&mut bus);
        assert_eq!(bus.writes(), [w32(F, 0); 8]);
        assert_eq!((Primitive::Triangles as u8, Primitive::TriangleFan as u8), (0x90, 0xa0));
        assert_eq!((Primitive::Lines as u8, Primitive::LineStrip as u8, Primitive::Points as u8), (0xa8, 0xb0, 0xb8));
    }

    #[test]
    fn the_modes_pack_into_bp_words() {
        assert_eq!(bp::word(0xfe, 0x1234_5678), 0xfe34_5678);
        assert_eq!(bp::gen_mode(0, 1, 1, Cull::None), 0x0000_0010);
        assert_eq!(bp::gen_mode(2, 2, 3, Cull::Back), 0x0000_4822);
        assert_eq!(bp::scissor(0, 0, 640, 480), [0x2015_6156, 0x213d_5335]);
        assert_eq!(bp::z_mode(true, Compare::LessEqual, true), 0x4000_0017);
        assert_eq!(bp::z_mode(false, Compare::Always, false), 0x4000_000e);
        assert_eq!(Blend::REPLACE.word(), 0x4100_0118);
        let over =
            Blend { blend: true, dither: true, source: Factor::SourceAlpha, destination: Factor::InverseSourceAlpha, ..Blend::REPLACE };
        assert_eq!(over.word(), 0x4100_04bd);
        assert_eq!(Blend { subtract: true, ..Blend::REPLACE }.word(), 0x4100_0918);
        assert_eq!(bp::pixel_format(PixelFormat::Rgba6Z24), 0x4300_0001);
        assert_eq!(bp::alpha_test(Compare::Greater, 0x10, Compare::Always, 0), 0xf33c_0010);
    }

    #[test]
    fn a_copy_is_its_source_its_destination_and_its_trigger() {
        assert_eq!(bp::copy_source(0, 0, 640, 480), [0x4900_0000, 0x4a07_7e7f]);
        assert_eq!(bp::copy_source(8, 16, 320, 240), [0x4900_4008, 0x4a03_bd3f]);
        assert_eq!(bp::copy_destination(0x0010_0000), 0x4b00_8000);
        assert_eq!(bp::copy_stride(640), 0x4d00_0028);
        assert_eq!(bp::copy_scale(256), 0x4e00_0100);
        assert_eq!(bp::clear(0x11, 0x22, 0x33, 0xff, 0x00ff_ffff), [0x4f00_ff11, 0x5000_2233, 0x51ff_ffff]);
        assert_eq!((bp::copy_to_display(true), bp::copy_to_display(false)), (0x5200_4803, 0x5200_4003));
    }

    #[test]
    fn the_tev_stages_pack_their_inputs() {
        // The stage passes the rasterized colour through.
        let pass = bp::tev_colour(0, ColourInput::Zero, ColourInput::Zero, ColourInput::Zero, ColourInput::Rasterized);
        assert_eq!(pass, 0xc008_fffa);
        assert_eq!(
            bp::tev_colour(1, ColourInput::Previous, ColourInput::Texture, ColourInput::TextureAlpha, ColourInput::Zero),
            0xc208_089f
        );
        assert_eq!(bp::tev_alpha(0, AlphaInput::Zero, AlphaInput::Zero, AlphaInput::Zero, AlphaInput::Rasterized), 0xc108_ffd0);
        assert_eq!(bp::tev_alpha(15, AlphaInput::Texture, AlphaInput::Previous, AlphaInput::Constant, AlphaInput::Zero), 0xdf08_8370);
        let plain = Order { texture: None, colour: 0 };
        let textured = Order { texture: Some((1, 2)), colour: 7 };
        assert_eq!(bp::tev_order(0, &plain, &plain), 0x2800_0000);
        assert_eq!(bp::tev_order(3, &textured, &plain), 0x2b00_03d1);
        assert_eq!(bp::tev_order(0, &plain, &textured), 0x283d_1000);
    }

    #[test]
    fn the_vertex_descriptor_and_format_pack_into_cp_words() {
        let descriptor = Descriptor { position: Source::Direct, colours: [Source::Direct, Source::None], ..Descriptor::default() };
        assert_eq!((descriptor.low(), descriptor.high()), (0x2200, 0));
        let mut indexed = Descriptor { matrix_index: true, position: Source::Index16, normal: Source::Index8, ..descriptor };
        indexed.texture_coordinates[0] = Source::Direct;
        indexed.texture_coordinates[7] = Source::Index16;
        assert_eq!((indexed.low(), indexed.high()), (0x3601, 0xc001));
        let format = Format {
            position_xyz: true,
            position: (Number::F32, 0),
            normal: Number::F32,
            colours: [(Colour::Rgba8, true), (Colour::Rgb565, false)],
            texture_st: true,
            texture: (Number::F32, 0),
        };
        assert_eq!(format.word(), 0x4121_7009);
        let fixed = Format {
            position_xyz: false,
            position: (Number::S16, 8),
            texture: (Number::U8, 7),
            colours: [(Colour::Rgb8, false); 2],
            ..format
        };
        assert_eq!(fixed.word(), 0x4e24_5086);
    }

    #[test]
    fn the_viewport_and_the_projection_are_floats() {
        let viewport = xf::viewport(0.0, 0.0, 640.0, 480.0, 0.0, 1.0);
        let expect = [320.0_f32, -240.0, 16_777_215.0, 662.0, 582.0, 16_777_215.0].map(f32::to_bits);
        assert_eq!(viewport, expect);
        assert_eq!(viewport[0], 0x43a0_0000);
        assert_eq!(xf::projection([1.0, 0.0, 2.0, 0.0, -1.0, -0.5], true), [0x3f80_0000, 0, 0x4000_0000, 0, 0xbf80_0000, 0xbf00_0000, 1]);
        assert_eq!(xf::projection([0.0; 6], false)[6], 0);
    }
}
