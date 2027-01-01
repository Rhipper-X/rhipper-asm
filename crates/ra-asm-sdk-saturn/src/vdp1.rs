//! The first video chip: it draws sprites, polygons and lines into a frame buffer of its own,
//! which the second chip then shows as one of its layers. Every register is 16 bits.
//!
//! What it draws is a list of command tables in its memory, 32 bytes each, the first at the
//! memory's start. Each table names a command, where to go next, and the command's colour,
//! texture and corners. [`Command`] builds one table; [`write`] puts it in the memory.

use crate::bus::Bus;
use crate::map::{VDP1, VDP1_VRAM};

/// The TV mode.
pub const TVMR: u32 = VDP1;
/// The frame buffer's change mode.
pub const FBCR: u32 = VDP1 + 0x02;
/// When drawing starts.
pub const PTMR: u32 = VDP1 + 0x04;
/// The colour the frame buffer is erased to.
pub const EWDR: u32 = VDP1 + 0x06;
/// The upper left corner of what is erased.
pub const EWLR: u32 = VDP1 + 0x08;
/// The lower right corner of what is erased.
pub const EWRR: u32 = VDP1 + 0x0a;
/// A write ends the drawing at once.
pub const ENDR: u32 = VDP1 + 0x0c;
/// The drawing's status, read only.
pub const EDSR: u32 = VDP1 + 0x10;
/// The address of the last command table drawn, divided by eight, read only.
pub const LOPR: u32 = VDP1 + 0x12;
/// The address of the command table being drawn, divided by eight, read only.
pub const COPR: u32 = VDP1 + 0x14;
/// The mode as it is now, read only.
pub const MODR: u32 = VDP1 + 0x16;

/// The TV mode: the frame buffer is erased during the vertical blank.
pub const TVMR_VBE: u16 = 1 << 3;
/// The TV mode: a pixel of the frame buffer is 8 bits, not 16.
pub const TVMR_8BPP: u16 = 1 << 0;
/// The change mode: the frame buffers change when the program says, not every frame.
pub const FBCR_MANUAL: u16 = 1 << 1;
/// The change mode: with [`FBCR_MANUAL`], the frame buffers change at the next vertical blank.
pub const FBCR_CHANGE: u16 = 1 << 0;
/// When drawing starts: never.
pub const PTMR_IDLE: u16 = 0;
/// When drawing starts: at this write.
pub const PTMR_NOW: u16 = 1;
/// When drawing starts: each time the frame buffers change.
pub const PTMR_ON_CHANGE: u16 = 2;
/// The status: the drawing of the current frame came to its end.
pub const EDSR_CURRENT_END: u16 = 1 << 1;
/// The status: the drawing of the frame before came to its end.
pub const EDSR_BEFORE_END: u16 = 1 << 0;

/// The bytes of one command table.
pub const TABLE: u32 = 32;

/// The first word of a table: the list ends here.
pub const CTRL_END: u16 = 1 << 15;
/// The first word: the shift of where to go next, three bits; see [`Jump`].
pub const CTRL_JUMP: u16 = 12;
/// The first word: the shift of the zoom point of a scaled sprite, four bits.
pub const CTRL_ZOOM: u16 = 8;
/// The first word: the texture is turned over top to bottom.
pub const CTRL_FLIP_V: u16 = 1 << 5;
/// The first word: the texture is turned over left to right.
pub const CTRL_FLIP_H: u16 = 1 << 4;

/// The draw mode, the third word of a table.
pub mod mode {
    /// The top bit of each pixel drawn is set.
    pub const MSB_ON: u16 = 1 << 15;
    /// A texture drawn smaller is sampled finely.
    pub const HIGH_SPEED_SHRINK: u16 = 1 << 12;
    /// The system clip is not tested: the caller knows the shape is inside.
    pub const NO_PRE_CLIP: u16 = 1 << 11;
    /// The user clip is used.
    pub const CLIP: u16 = 1 << 10;
    /// With [`CLIP`], only what is outside the user clip is drawn.
    pub const CLIP_OUTSIDE: u16 = 1 << 9;
    /// Every other pixel is drawn.
    pub const MESH: u16 = 1 << 8;
    /// A texture's end codes are not looked for.
    pub const NO_END_CODES: u16 = 1 << 7;
    /// A texture's pixels of value zero are drawn too.
    pub const NO_TRANSPARENCY: u16 = 1 << 6;
    /// The shift of the texture's colour mode, three bits; see [`Colours`](super::Colours).
    pub const COLOURS: u16 = 3;
    /// The colour calculation: the pixel replaces what is there.
    pub const REPLACE: u16 = 0;
    /// The colour calculation: what is there is darkened.
    pub const SHADOW: u16 = 1;
    /// The colour calculation: the pixel at half brightness.
    pub const HALF_LUMINANCE: u16 = 2;
    /// The colour calculation: half the pixel and half of what is there.
    pub const HALF_TRANSPARENT: u16 = 3;
    /// The colour calculation: the pixel with the corners' colours added.
    pub const GOURAUD: u16 = 4;
}

/// Where the chip goes after a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Jump {
    /// To the table after this one.
    Next = 0,
    /// To the table the link names.
    Assign = 1,
    /// To the table the link names, keeping the one after this to return to.
    Call = 2,
    /// Back to the table kept by the last call.
    Return = 3,
}

/// The first word: this table is passed over and not drawn. Added to a [`Jump`]'s code.
pub const CTRL_SKIP: u16 = 4 << CTRL_JUMP;

/// How the pixels of a texture are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colours {
    /// 4 bits a pixel, added to the colour word to index the colour memory.
    Bank16 = 0,
    /// 4 bits a pixel, looked up in a table of 16 colours in the chip's memory.
    Lookup16 = 1,
    /// 8 bits a pixel, of which six index the colour memory.
    Bank64 = 2,
    /// 8 bits a pixel, of which seven index the colour memory.
    Bank128 = 3,
    /// 8 bits a pixel, indexing the colour memory.
    Bank256 = 4,
    /// 16 bits a pixel: the colour itself.
    Rgb = 5,
}

/// A colour of five bits each of red, green and blue, with the top bit set that says it is a
/// colour and not an index.
pub const fn rgb(red: u16, green: u16, blue: u16) -> u16 {
    0x8000 | (blue & 31) << 10 | (green & 31) << 5 | (red & 31)
}

/// A texture in the chip's memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Texture {
    /// Its offset in the chip's memory, a multiple of eight.
    pub address: u32,
    /// Pixels across, a multiple of eight up to 504.
    pub width: u16,
    /// Pixels down, up to 255.
    pub height: u16,
    /// How its pixels are stored.
    pub colours: Colours,
    /// The colour word: the bank in the colour memory, or the offset of the lookup table
    /// divided by eight; nothing for [`Colours::Rgb`].
    pub colour: u16,
}

/// A point of the frame buffer, from the local origin.
pub type Point = (i16, i16);

/// One command table: sixteen words of 16 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command(pub [u16; 16]);

/// The places of a table's words.
const CTRL: usize = 0;
const LINK: usize = 1;
const PMOD: usize = 2;
const COLR: usize = 3;
const SRCA: usize = 4;
const SIZE: usize = 5;
const XA: usize = 6;
const GRDA: usize = 14;

impl Command {
    /// A table of command `code` with its corners from the first on.
    fn new(code: u16, points: &[Point]) -> Self {
        let mut words = [0; 16];
        words[CTRL] = code;
        for (i, (x, y)) in points.iter().enumerate() {
            words[XA + 2 * i] = *x as u16;
            words[XA + 2 * i + 1] = *y as u16;
        }
        Self(words)
    }

    /// A shape in one colour.
    fn shape(code: u16, points: &[Point], colour: u16, mode: u16) -> Self {
        let mut command = Self::new(code, points);
        command.0[PMOD] = mode;
        command.0[COLR] = colour;
        command
    }

    /// A shape filled from a texture.
    fn textured(code: u16, points: &[Point], texture: &Texture, mode: u16) -> Self {
        let mut command = Self::new(code, points);
        command.0[PMOD] = mode | (texture.colours as u16) << mode::COLOURS;
        command.0[COLR] = texture.colour;
        command.0[SRCA] = (texture.address / 8) as u16;
        command.0[SIZE] = ((texture.width / 8) & 0x3f) << 8 | (texture.height & 0xff);
        command
    }

    /// The last table of a list: nothing is drawn and the drawing ends.
    pub fn end() -> Self {
        Self::new(CTRL_END, &[])
    }

    /// Sets the system clip: nothing is drawn outside the rectangle from the frame buffer's
    /// corner to `(right, bottom)`.
    pub fn system_clip(right: i16, bottom: i16) -> Self {
        Self::new(9, &[(0, 0), (0, 0), (right, bottom)])
    }

    /// Sets the user clip: the rectangle from `upper_left` to `lower_right`.
    pub fn user_clip(upper_left: Point, lower_right: Point) -> Self {
        Self::new(8, &[upper_left, (0, 0), lower_right])
    }

    /// Sets the local origin: the point every later corner is counted from.
    pub fn local_origin(origin: Point) -> Self {
        Self::new(10, &[origin])
    }

    /// A sprite at its own size, its upper left corner at `at`.
    pub fn sprite(at: Point, texture: &Texture, mode: u16) -> Self {
        Self::textured(0, &[at], texture, mode)
    }

    /// A sprite stretched to fill the rectangle from `upper_left` to `lower_right`.
    pub fn scaled_sprite(upper_left: Point, lower_right: Point, texture: &Texture, mode: u16) -> Self {
        Self::textured(1, &[upper_left, (0, 0), lower_right], texture, mode)
    }

    /// A sprite stretched over four corners: the texture's upper left, upper right, lower
    /// right and lower left.
    pub fn distorted_sprite(corners: [Point; 4], texture: &Texture, mode: u16) -> Self {
        Self::textured(2, &corners, texture, mode)
    }

    /// A filled shape of four corners, given clockwise.
    pub fn polygon(corners: [Point; 4], colour: u16, mode: u16) -> Self {
        Self::shape(4, &corners, colour, mode)
    }

    /// The outline of a shape of four corners.
    pub fn polyline(corners: [Point; 4], colour: u16, mode: u16) -> Self {
        Self::shape(5, &corners, colour, mode)
    }

    /// A line from `from` to `to`.
    pub fn line(from: Point, to: Point, colour: u16, mode: u16) -> Self {
        Self::shape(6, &[from, to], colour, mode)
    }

    /// The command with where to go after it: `jump`, and for a jump or a call the offset of
    /// the table to go to, a multiple of eight.
    #[must_use]
    pub fn then(mut self, jump: Jump, link: u32) -> Self {
        self.0[CTRL] = self.0[CTRL] & !(7 << CTRL_JUMP) | (jump as u16) << CTRL_JUMP;
        self.0[LINK] = (link / 8) as u16;
        self
    }

    /// The command with its texture turned over.
    #[must_use]
    pub fn flipped(mut self, horizontal: bool, vertical: bool) -> Self {
        self.0[CTRL] |= if horizontal { CTRL_FLIP_H } else { 0 } | if vertical { CTRL_FLIP_V } else { 0 };
        self
    }

    /// The command shaded with the table of four colours, one a corner, at offset `table` of
    /// the chip's memory, a multiple of eight.
    #[must_use]
    pub fn shaded(mut self, table: u32) -> Self {
        self.0[PMOD] = self.0[PMOD] & !7 | mode::GOURAUD;
        self.0[GRDA] = (table / 8) as u16;
        self
    }
}

/// Writes a command table at offset `offset` of the chip's memory.
pub fn write(bus: &mut impl Bus, offset: u32, command: &Command) {
    for (i, word) in command.0.iter().enumerate() {
        bus.write16(VDP1_VRAM + offset + 2 * i as u32, *word);
    }
}

/// The erase corner of pixel `(x, y)`: the upper left one, whose `x` is a multiple of eight.
pub const fn erase_from(x: u16, y: u16) -> u16 {
    ((x / 8) & 0x3f) << 9 | (y & 0x1ff)
}

/// The erase corner of pixel `(x, y)`: the lower right one, just past what is erased, whose
/// `x` is a multiple of eight.
pub const fn erase_to(x: u16, y: u16) -> u16 {
    ((x / 8) & 0x7f) << 9 | (y & 0x1ff)
}

/// Sets the chip to draw 16-bit pixels once each frame, with the frame buffers changing every
/// frame and the new one erased to `colour` from its corner to `(width, height)`.
pub fn start(bus: &mut impl Bus, colour: u16, width: u16, height: u16) {
    bus.write16(TVMR, 0);
    bus.write16(FBCR, 0);
    bus.write16(EWDR, colour);
    bus.write16(EWLR, erase_from(0, 0));
    bus.write16(EWRR, erase_to(width, height));
    bus.write16(PTMR, PTMR_ON_CHANGE);
}

/// Whether the drawing of the current frame came to its end.
pub fn drawn(bus: &mut impl Bus) -> bool {
    bus.read16(EDSR) & EDSR_CURRENT_END != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w16};

    const TEXTURE: Texture = Texture { address: 0x1000, width: 32, height: 16, colours: Colours::Rgb, colour: 0 };

    #[test]
    fn the_setting_commands_have_their_codes_and_corners() {
        assert_eq!(Command::end().0, [0x8000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(Command::system_clip(319, 223).0, [9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 319, 223, 0, 0, 0, 0]);
        assert_eq!(Command::user_clip((8, 16), (100, 120)).0, [8, 0, 0, 0, 0, 0, 8, 16, 0, 0, 100, 120, 0, 0, 0, 0]);
        assert_eq!(Command::local_origin((160, 112)).0, [10, 0, 0, 0, 0, 0, 160, 112, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn the_sprites_carry_their_texture() {
        assert_eq!(Command::sprite((-4, 20), &TEXTURE, 0).0, [0, 0, 0x28, 0, 0x200, 0x410, 0xfffc, 20, 0, 0, 0, 0, 0, 0, 0, 0]);
        let banked = Texture { colours: Colours::Bank256, colour: 0x300, ..TEXTURE };
        assert_eq!(
            Command::scaled_sprite((0, 0), (63, 31), &banked, mode::NO_END_CODES).0,
            [1, 0, 0xa0, 0x300, 0x200, 0x410, 0, 0, 0, 0, 63, 31, 0, 0, 0, 0]
        );
        let corners = [(0, 0), (40, 4), (44, 30), (-2, 28)];
        assert_eq!(
            Command::distorted_sprite(corners, &TEXTURE, mode::MESH).flipped(true, true).0,
            [0x32, 0, 0x128, 0, 0x200, 0x410, 0, 0, 40, 4, 44, 30, 0xfffe, 28, 0, 0]
        );
    }

    #[test]
    fn the_shapes_carry_their_colour_and_the_modifiers_their_words() {
        let corners = [(0, 0), (10, 0), (10, 10), (0, 10)];
        assert_eq!(rgb(31, 0, 1), 0x841f);
        assert_eq!(Command::polygon(corners, 0x841f, 0).0, [4, 0, 0, 0x841f, 0, 0, 0, 0, 10, 0, 10, 10, 0, 10, 0, 0]);
        assert_eq!(
            Command::polyline(corners, 0xffff, mode::HALF_TRANSPARENT).shaded(0x2008).0,
            [5, 0, 4, 0xffff, 0, 0, 0, 0, 10, 0, 10, 10, 0, 10, 0x401, 0]
        );
        assert_eq!(
            Command::line((1, 2), (3, 4), 0x8000, 0).then(Jump::Assign, 0x400).0,
            [0x1006, 0x80, 0, 0x8000, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(Command::end().then(Jump::Return, 0).0[0], 0xb000);
        assert_eq!(Command::local_origin((0, 0)).then(Jump::Next, 0).0[0] | CTRL_SKIP, 0x400a);
    }

    #[test]
    fn a_table_is_sixteen_words_in_the_chips_memory() {
        let mut bus = Fake::new();
        write(&mut bus, 0x20, &Command::line((1, 2), (3, 4), 0x8000, 0));
        let writes = bus.writes();
        assert_eq!(writes.len(), 16);
        assert_eq!((writes[0], writes[3]), (w16(0x05c0_0020, 6), w16(0x05c0_0026, 0x8000)));
        assert_eq!(writes[9], w16(0x05c0_0032, 4));
    }

    #[test]
    fn the_chip_is_set_to_draw_each_frame_and_erase() {
        let mut bus = Fake::new();
        start(&mut bus, 0x8000, 320, 224);
        assert!(bus.wrote(&[
            w16(0x05d0_0000, 0),
            w16(0x05d0_0002, 0),
            w16(0x05d0_0006, 0x8000),
            w16(0x05d0_0008, 0),
            w16(0x05d0_000a, 0x50e0),
            w16(0x05d0_0004, 2),
        ]));
        assert!(!drawn(&mut bus));
        bus.set16(EDSR, 2);
        assert!(drawn(&mut bus));
    }
}
