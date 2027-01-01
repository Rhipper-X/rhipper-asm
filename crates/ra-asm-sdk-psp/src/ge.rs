//! The graphics engine's display list: words with a command in the high byte and 24 bits of
//! data. A program writes a list to memory and hands it to the engine with
//! [`crate::libs::ge::sceGeListEnQueue`].
//!
//! [`op`] names the commands, as this repository's machine names them. The functions build the
//! words of the commands whose data that machine reads, and [`List`] gathers them in a buffer.
//! A command that only holds a setting (a test, a blend, a light) is built with [`word`] or
//! [`float`] from its number; what its data means is not spelled out here.

/// The commands, and a table of them by name.
macro_rules! commands {
    ($($(#[$meta:meta])* $name:ident = $value:literal;)*) => {
        /// The commands, by the high byte of their word.
        pub mod op {
            $($(#[$meta])* pub const $name: u8 = $value;)*
            /// Every command named here.
            pub const ALL: &[(&str, u8)] = &[$((stringify!($name), $value)),*];
        }
    };
}

commands! {
    /// Where the vertices of the next drawing are.
    VERTICES = 0x01;
    /// Where its indices are.
    INDICES = 0x02;
    /// Draws: the kind of primitive and the count of vertices.
    PRIMITIVE = 0x04;
    BEZIER = 0x05;
    SPLINE = 0x06;
    BOX = 0x07;
    /// Goes on at another address.
    JUMP = 0x08;
    BOX_JUMP = 0x09;
    /// Goes on at another address and comes back at [`RETURN`].
    CALL = 0x0a;
    RETURN = 0x0b;
    /// Ends the list.
    END = 0x0c;
    /// Raises the signal interrupt.
    SIGNAL = 0x0e;
    /// Raises the finish interrupt.
    FINISH = 0x0f;
    /// The top byte of the addresses that follow.
    BASE = 0x10;
    /// How a vertex lies in memory: the `vertex` bits.
    VERTEX = 0x12;
    /// An offset added to every address.
    OFFSET = 0x13;
    /// Makes the offset the address of this command.
    ORIGIN = 0x14;
    /// The drawing region's two corners, in two commands.
    REGION = 0x15;
    LIGHTING = 0x17;
    /// The first of four switches, a light each.
    LIGHT = 0x18;
    DEPTH_CLAMP = 0x1c;
    CULLING = 0x1d;
    TEXTURING = 0x1e;
    FOGGING = 0x1f;
    DITHERING = 0x20;
    BLENDING = 0x21;
    ALPHA_TESTING = 0x22;
    DEPTH_TESTING = 0x23;
    STENCIL_TESTING = 0x24;
    COLOR_TESTING = 0x27;
    LOGIC = 0x28;
    /// Picks where the next bone matrix number goes; the command after it feeds one number.
    BONE = 0x2a;
    MORPH = 0x2c;
    DIVISION = 0x36;
    PATCH = 0x37;
    PATCH_FACE = 0x38;
    /// The world matrix; the command after it feeds one number.
    WORLD = 0x3a;
    /// The view matrix; the command after it feeds one number.
    VIEW = 0x3c;
    /// The projection matrix; the command after it feeds one number.
    PROJECTION = 0x3e;
    /// The texture matrix; the command after it feeds one number.
    TEXTURE = 0x40;
    /// The viewport: three scales, then three centres.
    VIEWPORT = 0x42;
    TEXTURE_SCALE = 0x48;
    /// The screen's offset: across, then down.
    SCREEN = 0x4c;
    SHADING = 0x50;
    REVERSED = 0x51;
    MATERIAL = 0x53;
    EMISSIVE = 0x54;
    AMBIENT = 0x55;
    DIFFUSE = 0x56;
    SPECULAR = 0x57;
    AMBIENT_ALPHA = 0x58;
    SHININESS = 0x5b;
    SCENE = 0x5c;
    SCENE_ALPHA = 0x5d;
    LIGHT_MODE = 0x5e;
    LIGHT_KIND = 0x5f;
    LIGHT_PLACE = 0x63;
    LIGHT_WAY = 0x6f;
    LIGHT_FALL = 0x7b;
    LIGHT_EXPONENT = 0x87;
    LIGHT_CUT = 0x8b;
    LIGHT_COLOR = 0x8f;
    CULL = 0x9b;
    /// The frame buffer's address, its low 24 bits.
    FRAME = 0x9c;
    /// The frame buffer's width, under the top byte of its address.
    FRAME_WIDTH = 0x9d;
    DEPTH = 0x9e;
    DEPTH_WIDTH = 0x9f;
    /// The first of eight texture levels' addresses.
    IMAGE = 0xa0;
    IMAGE_WIDTH = 0xa8;
    PALETTE = 0xb0;
    PALETTE_HIGH = 0xb1;
    COPY_FROM = 0xb2;
    COPY_FROM_WIDTH = 0xb3;
    COPY_TO = 0xb4;
    COPY_TO_WIDTH = 0xb5;
    IMAGE_SIZE = 0xb8;
    MAPPING = 0xc0;
    SHADE_MAP = 0xc1;
    IMAGE_MODE = 0xc2;
    IMAGE_FORMAT = 0xc3;
    LOAD_PALETTE = 0xc4;
    PALETTE_FORMAT = 0xc5;
    FILTER = 0xc6;
    WRAP = 0xc7;
    LEVEL = 0xc8;
    FUNCTION = 0xc9;
    ENVIRONMENT = 0xca;
    FOG_END = 0xcd;
    FOG_SLOPE = 0xce;
    FOG_COLOR = 0xcf;
    LEVEL_SLOPE = 0xd0;
    /// The frame buffer's pixel format, a `FORMAT_*` of [`crate::libs::display`].
    PIXEL = 0xd2;
    CLEAR = 0xd3;
    /// The scissor's two corners, in two commands.
    SCISSOR = 0xd4;
    DEPTH_LEAST = 0xd6;
    DEPTH_MOST = 0xd7;
    COLOR_TEST = 0xd8;
    COLOR_WANTED = 0xd9;
    COLOR_MASK = 0xda;
    ALPHA_TEST = 0xdb;
    STENCIL_TEST = 0xdc;
    STENCIL_DOES = 0xdd;
    DEPTH_TEST = 0xde;
    BLEND = 0xdf;
    BLEND_FIXED = 0xe0;
    DITHER = 0xe2;
    LOGIC_OP = 0xe6;
    DEPTH_KEPT = 0xe7;
    KEPT = 0xe8;
    KEPT_ALPHA = 0xe9;
    /// Copies a rectangle of pixels.
    COPY = 0xea;
    COPY_FROM_AT = 0xeb;
    COPY_TO_AT = 0xec;
    COPY_SIZE = 0xee;
}

/// The kinds of primitive a [`primitive`] draws.
pub mod kind {
    pub const POINTS: u32 = 0;
    pub const LINES: u32 = 1;
    pub const LINE_STRIP: u32 = 2;
    pub const TRIANGLES: u32 = 3;
    pub const TRIANGLE_STRIP: u32 = 4;
    pub const TRIANGLE_FAN: u32 = 5;
    /// Rectangles, each from two corners.
    pub const SPRITES: u32 = 6;
}

/// The bits of the [`op::VERTEX`] command: which parts a vertex has and how each is stored. In
/// memory the parts come in this order: weights, texture, color, normal, place, each aligned to
/// its own size.
pub mod vertex {
    /// Texture coordinates as two bytes, two halves or two floats.
    pub const TEXTURE_8: u32 = 1;
    pub const TEXTURE_16: u32 = 2;
    pub const TEXTURE_FLOAT: u32 = 3;
    /// A color in 16 bits of one of three layouts, or in 32.
    pub const COLOR_565: u32 = 4 << 2;
    pub const COLOR_5551: u32 = 5 << 2;
    pub const COLOR_4444: u32 = 6 << 2;
    pub const COLOR_8888: u32 = 7 << 2;
    /// A normal as three bytes, halves or floats.
    pub const NORMAL_8: u32 = 1 << 5;
    pub const NORMAL_16: u32 = 2 << 5;
    pub const NORMAL_FLOAT: u32 = 3 << 5;
    /// The place as three bytes, halves or floats.
    pub const PLACE_8: u32 = 1 << 7;
    pub const PLACE_16: u32 = 2 << 7;
    pub const PLACE_FLOAT: u32 = 3 << 7;
    /// Bone weights as bytes, halves or floats.
    pub const WEIGHT_8: u32 = 1 << 9;
    pub const WEIGHT_16: u32 = 2 << 9;
    pub const WEIGHT_FLOAT: u32 = 3 << 9;
    /// The vertices are picked by indices of one, two or four bytes.
    pub const INDEX_8: u32 = 1 << 11;
    pub const INDEX_16: u32 = 2 << 11;
    pub const INDEX_32: u32 = 3 << 11;
    /// The place is already the screen's: no matrix, no lighting.
    pub const FLAT: u32 = 1 << 23;

    /// The bits for `count` weights a vertex, one to eight.
    pub const fn weights(count: u32) -> u32 {
        (count.saturating_sub(1) & 7) << 14
    }

    /// The bits for `count` forms of a morphed vertex, one to eight.
    pub const fn morphs(count: u32) -> u32 {
        (count.saturating_sub(1) & 7) << 18
    }
}

/// A command with its data, of which the low 24 bits count.
pub const fn word(command: u8, data: u32) -> u32 {
    (command as u32) << 24 | data & 0x00ff_ffff
}

/// A command whose data is a number: the float's top 24 bits.
pub const fn float(command: u8, value: f32) -> u32 {
    word(command, value.to_bits() >> 8)
}

/// The number a command's data holds, as [`float`] stored it.
pub const fn number(data: u32) -> f32 {
    f32::from_bits(data << 8)
}

/// The command that gives the top byte of the addresses after it.
pub const fn base(address: u32) -> u32 {
    word(op::BASE, address >> 8 & 0x00ff_0000)
}

/// An address for a command that takes one: its top byte, then the command with the rest.
pub const fn address(command: u8, address: u32) -> [u32; 2] {
    [base(address), word(command, address)]
}

/// Draws `count` vertices as primitives of a [`kind`].
pub const fn primitive(kind: u32, count: u16) -> u32 {
    word(op::PRIMITIVE, (kind & 7) << 16 | count as u32)
}

/// The frame buffer the engine draws into: its address and its width in pixels.
pub const fn frame(address: u32, width: u32) -> [u32; 2] {
    [word(op::FRAME, address), word(op::FRAME_WIDTH, address >> 8 & 0x00ff_0000 | width & 0xffff)]
}

/// Two corners, each ten bits across under ten bits down, in a command and the one after it:
/// [`op::SCISSOR`] or [`op::REGION`].
pub const fn corners(command: u8, left: u32, top: u32, right: u32, bottom: u32) -> [u32; 2] {
    [word(command, (top & 0x3ff) << 10 | left & 0x3ff), word(command + 1, (bottom & 0x3ff) << 10 | right & 0x3ff)]
}

/// The end of a list: the finish interrupt, then the end.
pub const FINISH: [u32; 2] = [word(op::FINISH, 0), word(op::END, 0)];

/// The list's buffer is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

/// A display list being written into a buffer of words.
#[derive(Debug)]
pub struct List<'a> {
    words: &'a mut [u32],
    len: usize,
}

impl<'a> List<'a> {
    /// An empty list in `words`.
    pub fn new(words: &'a mut [u32]) -> Self {
        Self { words, len: 0 }
    }

    /// The words written so far.
    pub fn words(&self) -> &[u32] {
        &self.words[..self.len]
    }

    /// The bytes written so far: where, past the list's start, the engine is to stop.
    pub fn size(&self) -> usize {
        4 * self.len
    }

    /// Adds words.
    pub fn push(&mut self, words: &[u32]) -> Result<(), Full> {
        let end = self.len + words.len();
        self.words.get_mut(self.len..end).ok_or(Full)?.copy_from_slice(words);
        self.len = end;
        Ok(())
    }

    /// Adds a command with its data.
    pub fn command(&mut self, command: u8, data: u32) -> Result<(), Full> {
        self.push(&[word(command, data)])
    }

    /// Adds a whole matrix: the command that picks it ([`op::WORLD`], [`op::VIEW`],
    /// [`op::PROJECTION`], [`op::TEXTURE`], or [`op::BONE`] with the number of the bone's first
    /// entry in `first`), then a word a number through the command after it.
    pub fn matrix(&mut self, command: u8, first: u32, numbers: &[f32]) -> Result<(), Full> {
        if self.len + 1 + numbers.len() > self.words.len() {
            return Err(Full);
        }
        self.command(command, first)?;
        for number in numbers {
            self.push(&[float(command + 1, *number)])?;
        }
        Ok(())
    }

    /// Adds a drawing: where the vertices are, how each lies, and the primitive.
    pub fn draw(&mut self, kind: u32, layout: u32, vertices: u32, count: u16) -> Result<(), Full> {
        let [base, at] = address(op::VERTICES, vertices);
        self.push(&[word(op::VERTEX, layout), base, at, primitive(kind, count)])
    }

    /// Ends the list.
    pub fn finish(&mut self) -> Result<(), Full> {
        self.push(&FINISH)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An address as the repository's engine puts one together from the two commands.
    fn taken(words: [u32; 2]) -> u32 {
        (words[0] & 0xff_ffff) << 8 & 0xff00_0000 | words[1] & 0xff_ffff
    }

    #[test]
    fn a_word_is_a_command_over_24_bits() {
        assert_eq!(word(op::PIXEL, 3), 0xd200_0003);
        assert_eq!(word(op::END, 0xffff_ffff), 0x0cff_ffff);
        assert_eq!(float(op::VIEWPORT, 240.0), 0x4200_0000 | 240f32.to_bits() >> 8);
        assert_eq!(number(float(op::VIEWPORT, -136.0) & 0xff_ffff).to_bits(), (-136f32).to_bits());
    }

    #[test]
    fn an_address_is_split_over_two_commands() {
        let words = address(op::VERTICES, 0x0912_3456);
        assert_eq!(words, [0x1009_0000, 0x0112_3456]);
        assert_eq!(taken(words), 0x0912_3456);
        assert_eq!(taken(address(op::JUMP, 0x0880_4000)), 0x0880_4000);
        // The frame buffer's top byte rides with its width.
        assert_eq!(frame(0x0400_0000, 512), [0x9c00_0000, 0x9d04_0000 | 512]);
        assert_eq!(corners(op::SCISSOR, 0, 0, 479, 271), [0xd400_0000, 0xd500_0000 | 0x10f << 10 | 0x1df]);
    }

    #[test]
    fn a_list_gathers_words_until_its_buffer_is_full() {
        let mut buffer = [0; 22];
        let mut list = List::new(&mut buffer);
        list.push(&frame(0x0400_0000, 512)).unwrap();
        list.command(op::PIXEL, 3).unwrap();
        list.matrix(op::WORLD, 0, &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]).unwrap();
        list.draw(kind::SPRITES, vertex::FLAT | vertex::COLOR_8888 | vertex::PLACE_16, 0x0890_0000, 2).unwrap();
        assert_eq!(list.matrix(op::VIEW, 0, &[0.0; 12]), Err(Full), "a matrix goes in whole or not at all");
        list.finish().unwrap();
        assert_eq!(list.command(op::END, 0), Err(Full));
        assert_eq!(list.size(), 4 * 22);
        let words = list.words();
        assert_eq!(words[3], 0x3a00_0000);
        assert_eq!(words[4], 0x3b00_0000 | 1f32.to_bits() >> 8);
        assert_eq!(&words[16..], [0x1280_011c, 0x1008_0000, 0x0190_0000, 0x0406_0002, 0x0f00_0000, 0x0c00_0000]);
    }

    #[test]
    fn the_vertex_bits_are_fields() {
        assert_eq!(vertex::weights(1) | vertex::morphs(1), 0);
        assert_eq!(vertex::weights(8), 7 << 14);
        assert_eq!(vertex::morphs(2), 1 << 18);
        assert_eq!(primitive(kind::TRIANGLE_STRIP, 4), 0x0404_0004);
    }
}
