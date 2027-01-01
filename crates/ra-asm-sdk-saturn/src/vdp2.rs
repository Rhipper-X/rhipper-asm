//! The second video chip: it makes the picture. It shows up to four scroll screens (NBG0 to
//! NBG3) and a rotating one (RBG0), each made of cells named by a pattern table or, for some,
//! one bitmap; the first chip's frame buffer as a sprite layer; and a back colour behind them
//! all. Priorities say which is in front. Every register is 16 bits.
//!
//! The chip's memory is four banks of 128 KiB (A0, A1, B0, B1). In each of the eight slots of
//! a dot's time the chip can read one thing from each bank, and the cycle pattern registers
//! say what: a screen is shown only if the banks its data is in have the reads it needs.

use crate::bus::Bus;
use crate::map::{COLOUR_RAM, VDP2};

/// The TV mode.
pub const TVMD: u32 = VDP2;
/// The external signals.
pub const EXTEN: u32 = VDP2 + 0x02;
/// The screen's status, read only.
pub const TVSTAT: u32 = VDP2 + 0x04;
/// The size of the chip's memory.
pub const VRSIZE: u32 = VDP2 + 0x06;
/// The horizontal counter, read only.
pub const HCNT: u32 = VDP2 + 0x08;
/// The vertical counter, read only.
pub const VCNT: u32 = VDP2 + 0x0a;
/// The memory control: the colour memory's mode and the banks.
pub const RAMCTL: u32 = VDP2 + 0x0e;
/// The cycle pattern of bank A0, slots 0 to 3. The upper half and the other banks follow, two
/// bytes apart: A0 upper, A1 lower, A1 upper, B0 lower, B0 upper, B1 lower, B1 upper.
pub const CYCA0L: u32 = VDP2 + 0x10;
/// Which screens are shown.
pub const BGON: u32 = VDP2 + 0x20;
/// The mosaic.
pub const MZCTL: u32 = VDP2 + 0x22;
/// The special function codes' select.
pub const SFSEL: u32 = VDP2 + 0x24;
/// The special function codes.
pub const SFCODE: u32 = VDP2 + 0x26;
/// The character control of NBG0 and NBG1.
pub const CHCTLA: u32 = VDP2 + 0x28;
/// The character control of NBG2, NBG3 and RBG0.
pub const CHCTLB: u32 = VDP2 + 0x2a;
/// The bitmap palette numbers of NBG0 and NBG1.
pub const BMPNA: u32 = VDP2 + 0x2c;
/// The bitmap palette number of RBG0.
pub const BMPNB: u32 = VDP2 + 0x2e;
/// The pattern name control of NBG0; NBG1 to NBG3 and RBG0 follow, two bytes apart.
pub const PNCN0: u32 = VDP2 + 0x30;
/// The plane sizes.
pub const PLSZ: u32 = VDP2 + 0x3a;
/// The map offsets of NBG0 to NBG3.
pub const MPOFN: u32 = VDP2 + 0x3c;
/// The map offsets of the rotating screen's two sets.
pub const MPOFR: u32 = VDP2 + 0x3e;
/// The map of NBG0's planes A and B. Planes C and D follow, then the same two for NBG1 to
/// NBG3, two bytes apart.
pub const MPABN0: u32 = VDP2 + 0x40;
/// The map of the rotating screen's first set, planes A and B; the other fourteen planes and
/// the second set follow, two bytes apart.
pub const MPABRA: u32 = VDP2 + 0x50;
/// NBG0's scroll across: the whole part, eleven bits. Then its fraction, the scroll down in
/// the same two parts, and the two zooms in the same two parts each, two bytes apart.
pub const SCXIN0: u32 = VDP2 + 0x70;
/// NBG1's scroll across, laid out as [`SCXIN0`].
pub const SCXIN1: u32 = VDP2 + 0x80;
/// NBG2's scroll across, whole pixels; its scroll down follows.
pub const SCXN2: u32 = VDP2 + 0x90;
/// NBG3's scroll across, whole pixels; its scroll down follows.
pub const SCXN3: u32 = VDP2 + 0x94;
/// The reduction enables.
pub const ZMCTL: u32 = VDP2 + 0x98;
/// The line and vertical cell scroll control.
pub const SCRCTL: u32 = VDP2 + 0x9a;
/// The address of the vertical cell scroll table, upper half; the lower follows.
pub const VCSTAU: u32 = VDP2 + 0x9c;
/// The address of NBG0's line scroll table, upper half; its lower and NBG1's two follow.
pub const LSTA0U: u32 = VDP2 + 0xa0;
/// The address of the line colour table, upper half; the lower follows.
pub const LCTAU: u32 = VDP2 + 0xa8;
/// The address of the back colour, upper half, and whether there is one a line.
pub const BKTAU: u32 = VDP2 + 0xac;
/// The address of the back colour, lower half.
pub const BKTAL: u32 = VDP2 + 0xae;
/// The rotation parameter mode.
pub const RPMD: u32 = VDP2 + 0xb0;
/// The rotation parameter read control.
pub const RPRCTL: u32 = VDP2 + 0xb2;
/// The coefficient table control.
pub const KTCTL: u32 = VDP2 + 0xb4;
/// The coefficient table's offset.
pub const KTAOF: u32 = VDP2 + 0xb6;
/// The pattern shown past the first rotation set's edge; the second's follows.
pub const OVPNRA: u32 = VDP2 + 0xb8;
/// The address of the rotation parameter table, upper half; the lower follows.
pub const RPTAU: u32 = VDP2 + 0xbc;
/// The first window's left edge; its top, right and bottom and the second window's four
/// follow, two bytes apart.
pub const WPSX0: u32 = VDP2 + 0xc0;
/// The window control of NBG0 and NBG1; three more follow, two bytes apart: NBG2 and NBG3,
/// RBG0 and the sprites, the rotation and the colour calculation.
pub const WCTLA: u32 = VDP2 + 0xd0;
/// The address of the first line window table, upper half; its lower and the second's two
/// follow.
pub const LWTA0U: u32 = VDP2 + 0xd8;
/// The sprite control.
pub const SPCTL: u32 = VDP2 + 0xe0;
/// The shadow control.
pub const SDCTL: u32 = VDP2 + 0xe2;
/// The colour memory offsets of NBG0 to NBG3.
pub const CRAOFA: u32 = VDP2 + 0xe4;
/// The colour memory offsets of RBG0 and the sprites.
pub const CRAOFB: u32 = VDP2 + 0xe6;
/// The line colour enables.
pub const LNCLEN: u32 = VDP2 + 0xe8;
/// The special priority mode.
pub const SFPRMD: u32 = VDP2 + 0xea;
/// The colour calculation control.
pub const CCCTL: u32 = VDP2 + 0xec;
/// The special colour calculation mode.
pub const SFCCMD: u32 = VDP2 + 0xee;
/// The priorities of sprite registers 0 and 1; three more follow for registers 2 to 7.
pub const PRISA: u32 = VDP2 + 0xf0;
/// The priorities of NBG0 and NBG1.
pub const PRINA: u32 = VDP2 + 0xf8;
/// The priorities of NBG2 and NBG3.
pub const PRINB: u32 = VDP2 + 0xfa;
/// The priority of RBG0.
pub const PRIR: u32 = VDP2 + 0xfc;
/// The colour calculation ratios of sprite registers 0 and 1; three more follow.
pub const CCRSA: u32 = VDP2 + 0x100;
/// The colour calculation ratios of NBG0 and NBG1.
pub const CCRNA: u32 = VDP2 + 0x108;
/// The colour calculation ratios of NBG2 and NBG3.
pub const CCRNB: u32 = VDP2 + 0x10a;
/// The colour calculation ratio of RBG0.
pub const CCRR: u32 = VDP2 + 0x10c;
/// The colour calculation ratios of the line colour and the back colour.
pub const CCRLB: u32 = VDP2 + 0x10e;
/// The colour offset enables.
pub const CLOFEN: u32 = VDP2 + 0x110;
/// Which of the two colour offsets each screen takes.
pub const CLOFSL: u32 = VDP2 + 0x112;
/// Colour offset A's red; its green and blue and offset B's three follow, two bytes apart.
pub const COAR: u32 = VDP2 + 0x114;

/// The TV mode: the picture is shown; clear, the screen is blank.
pub const TVMD_DISPLAY: u16 = 1 << 15;
/// The TV mode: the border is the back colour, not black.
pub const TVMD_BORDER: u16 = 1 << 8;

/// The status: the vertical blank.
pub const TVSTAT_VBLANK: u16 = 1 << 3;
/// The status: the horizontal blank.
pub const TVSTAT_HBLANK: u16 = 1 << 2;
/// The status: the odd field is shown.
pub const TVSTAT_ODD: u16 = 1 << 1;
/// The status: the console is a PAL one.
pub const TVSTAT_PAL: u16 = 1 << 0;

/// How the lines of the two fields lie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interlace {
    /// Each field shows the same lines.
    None = 0,
    /// The fields are half a line apart and show the same picture.
    Single = 2,
    /// The fields are half a line apart and show alternate lines of the picture.
    Double = 3,
}

/// The lines of the picture. 256 is for a PAL console only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lines {
    /// 224 lines.
    L224 = 0,
    /// 240 lines.
    L240 = 1,
    /// 256 lines.
    L256 = 2,
}

/// The pixels across. 352 and 704 need the system clock changed to the one that goes with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    /// 320 pixels.
    W320 = 0,
    /// 352 pixels.
    W352 = 1,
    /// 640 pixels.
    W640 = 2,
    /// 704 pixels.
    W704 = 3,
}

/// The TV mode register.
pub const fn tvmd(display: bool, interlace: Interlace, lines: Lines, width: Width) -> u16 {
    (if display { TVMD_DISPLAY } else { 0 }) | (interlace as u16) << 6 | (lines as u16) << 4 | width as u16
}

/// How the colour memory is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColourMode {
    /// 1024 colours of five bits each of red, green and blue; the second half mirrors the first.
    Rgb555x1024 = 0,
    /// 2048 colours of five bits each.
    Rgb555x2048 = 1,
    /// 1024 colours of eight bits each, a colour in 32 bits.
    Rgb888x1024 = 2,
}

/// The memory control register: the colour memory's mode, whether the colour memory holds the
/// rotation's coefficients, and whether banks A and B are each split in two.
pub const fn ramctl(mode: ColourMode, coefficients: bool, split_a: bool, split_b: bool) -> u16 {
    (coefficients as u16) << 15 | (mode as u16) << 12 | (split_b as u16) << 9 | (split_a as u16) << 8
}

/// What one slot of a cycle pattern reads.
pub mod cycle {
    /// The pattern names of NBG0; NBG1 to NBG3 are the next three codes.
    pub const NAMES_N0: u8 = 0;
    /// The cells or the bitmap of NBG0; NBG1 to NBG3 are the next three codes.
    pub const CELLS_N0: u8 = 4;
    /// The vertical cell scroll table of NBG0; NBG1 is the next code.
    pub const CELL_SCROLL_N0: u8 = 0xc;
    /// The processor may read and write the bank.
    pub const PROCESSOR: u8 = 0xe;
    /// Nothing.
    pub const NOTHING: u8 = 0xf;

    /// The two registers of one bank's pattern, lower then upper: what slots 0 to 7 read.
    pub const fn pattern(slots: [u8; 8]) -> (u16, u16) {
        (half(slots[0], slots[1], slots[2], slots[3]), half(slots[4], slots[5], slots[6], slots[7]))
    }

    /// Four slots as one register.
    const fn half(a: u8, b: u8, c: u8, d: u8) -> u16 {
        (a as u16 & 15) << 12 | (b as u16 & 15) << 8 | (c as u16 & 15) << 4 | (d as u16 & 15)
    }
}

/// The bits of the screen enable register.
pub mod bgon {
    /// NBG0 is shown; NBG1 to NBG3 are the next three bits.
    pub const N0: u16 = 1 << 0;
    /// NBG1 is shown.
    pub const N1: u16 = 1 << 1;
    /// NBG2 is shown.
    pub const N2: u16 = 1 << 2;
    /// NBG3 is shown.
    pub const N3: u16 = 1 << 3;
    /// RBG0 is shown.
    pub const R0: u16 = 1 << 4;
    /// NBG0 is the second rotating screen.
    pub const R1: u16 = 1 << 5;
    /// NBG0's pixels of value zero are drawn; NBG1 to NBG3 are the next three bits.
    pub const N0_OPAQUE: u16 = 1 << 8;
    /// RBG0's pixels of value zero are drawn.
    pub const R0_OPAQUE: u16 = 1 << 12;
}

/// How many colours a screen's pixels can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colours {
    /// 16, through a palette: 4 bits a pixel.
    C16 = 0,
    /// 256, through a palette: 8 bits a pixel.
    C256 = 1,
    /// 2048, through a palette: 16 bits a pixel.
    C2048 = 2,
    /// 32 768: 16 bits a pixel, the colour itself.
    Rgb555 = 3,
    /// 16.7 million: 32 bits a pixel, the colour itself.
    Rgb888 = 4,
}

/// The size of a bitmap in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitmapSize {
    /// 512 across, 256 down.
    B512x256 = 0,
    /// 512 across, 512 down.
    B512x512 = 1,
    /// 1024 across, 256 down.
    B1024x256 = 2,
    /// 1024 across, 512 down.
    B1024x512 = 3,
}

/// What a screen is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    /// Its colours. NBG1 has up to 32 768; NBG2 and NBG3 have 16 or 256.
    pub colours: Colours,
    /// The size of its bitmap, or nothing for a screen of cells. NBG2 and NBG3 have no bitmap;
    /// RBG0's is 512 across.
    pub bitmap: Option<BitmapSize>,
    /// Its cells are two patterns square, not one.
    pub large_cells: bool,
}

impl Screen {
    /// A screen of cells of one pattern.
    pub const fn cells(colours: Colours) -> Self {
        Self { colours, bitmap: None, large_cells: false }
    }

    /// A screen that is one bitmap.
    pub const fn bitmap(colours: Colours, size: BitmapSize) -> Self {
        Self { colours, bitmap: Some(size), large_cells: false }
    }

    /// The screen's low four bits of character control: the cell size, the bitmap enable and
    /// the bitmap's size.
    const fn shape(self) -> u16 {
        let bitmap = match self.bitmap {
            Some(size) => 2 | (size as u16) << 2,
            None => 0,
        };
        self.large_cells as u16 | bitmap
    }
}

/// The character control of NBG0 and NBG1.
pub const fn chctla(n0: &Screen, n1: &Screen) -> u16 {
    n0.shape() | (n0.colours as u16) << 4 | n1.shape() << 8 | (n1.colours as u16 & 3) << 12
}

/// The character control of NBG2, NBG3 and RBG0.
pub const fn chctlb(n2: &Screen, n3: &Screen, r0: &Screen) -> u16 {
    small(*n2) | small(*n3) << 4 | (r0.shape() & 7) << 8 | (r0.colours as u16) << 12
}

/// The two bits of NBG2 or NBG3: the cell size and whether it has 256 colours.
const fn small(screen: Screen) -> u16 {
    screen.large_cells as u16 | (screen.colours as u16 & 1) << 1
}

/// How a screen of cells names its patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Names {
    /// A pattern name is one word of 16 bits, not two; the rest of this says what the missing
    /// bits are.
    pub one_word: bool,
    /// With one word: the name has twelve bits of character number and no flip bits, not ten
    /// and two flip bits.
    pub wide_number: bool,
    /// With one word: every cell has the special priority bit.
    pub priority: bool,
    /// With one word: every cell has the special colour calculation bit.
    pub colour_calculation: bool,
    /// With one word: the upper three bits of every cell's palette number.
    pub palette: u16,
    /// With one word: the upper five bits of every cell's character number.
    pub number: u16,
}

/// A pattern name control register.
pub const fn pncn(names: &Names) -> u16 {
    (names.one_word as u16) << 15
        | (names.wide_number as u16) << 14
        | (names.priority as u16) << 9
        | (names.colour_calculation as u16) << 8
        | (names.palette & 7) << 5
        | (names.number & 31)
}

/// A pattern name of two words: the cell is turned over top to bottom.
pub const NAME_FLIP_V: u32 = 1 << 31;
/// A pattern name of two words: the cell is turned over left to right.
pub const NAME_FLIP_H: u32 = 1 << 30;
/// A pattern name of two words: the cell has the special priority bit.
pub const NAME_PRIORITY: u32 = 1 << 29;
/// A pattern name of two words: the cell has the special colour calculation bit.
pub const NAME_COLOUR_CALCULATION: u32 = 1 << 28;

/// A pattern name of two words: the character's number, its palette, and the `NAME` bits.
pub const fn pattern_name(number: u32, palette: u32, flags: u32) -> u32 {
    flags & 0xf000_0000 | (palette & 0x7f) << 16 | (number & 0x7fff)
}

/// The plane size register: for each of NBG0 to NBG3, 0 for a plane of one page, 1 for two
/// pages across, 3 for two across and two down.
pub const fn plsz(n0: u16, n1: u16, n2: u16, n3: u16) -> u16 {
    (n0 & 3) | (n1 & 3) << 2 | (n2 & 3) << 4 | (n3 & 3) << 6
}

/// The map offset register: for each of NBG0 to NBG3, three bits above the six of a map
/// register. For a bitmap it is the bitmap's place in the chip's memory, in units of 128 KiB.
pub const fn mpofn(n0: u16, n1: u16, n2: u16, n3: u16) -> u16 {
    (n0 & 7) | (n1 & 7) << 4 | (n2 & 7) << 8 | (n3 & 7) << 12
}

/// A map register: the pages of two planes, six bits each, the first named in the register's
/// description in the low byte.
pub const fn map(first: u16, second: u16) -> u16 {
    (first & 0x3f) | (second & 0x3f) << 8
}

/// A priority register of two screens, each 0 to 7, the first named in the register's
/// description in the low byte. Zero hides a screen; the highest is in front.
pub const fn priorities(first: u16, second: u16) -> u16 {
    (first & 7) | (second & 7) << 8
}

/// A colour of the colour memory in its 16-bit modes: five bits each.
pub const fn colour(red: u16, green: u16, blue: u16) -> u16 {
    (blue & 31) << 10 | (green & 31) << 5 | (red & 31)
}

/// Writes colours to the colour memory from entry `first` on, in one of its 16-bit modes.
pub fn set_colours(bus: &mut impl Bus, first: u32, colours: &[u16]) {
    for (i, colour) in colours.iter().enumerate() {
        bus.write16(COLOUR_RAM + 2 * (first + i as u32), *colour);
    }
}

/// Puts the one back colour at `offset` of the chip's memory, an even offset, and points the
/// chip at it.
pub fn set_back_colour(bus: &mut impl Bus, offset: u32, colour: u16) {
    bus.write16(crate::map::VDP2_VRAM + offset, colour);
    bus.write16(BKTAU, (offset >> 17) as u16 & 7);
    bus.write16(BKTAL, (offset >> 1) as u16);
}

/// Sets the scroll of NBG0 or NBG1, `screen` 0 or 1: each in 256ths of a pixel.
pub fn set_scroll(bus: &mut impl Bus, screen: u32, x: u32, y: u32) {
    let at = if screen == 0 { SCXIN0 } else { SCXIN1 };
    bus.write16(at, (x >> 8) as u16 & 0x7ff);
    bus.write16(at + 2, (x << 8) as u16);
    bus.write16(at + 4, (y >> 8) as u16 & 0x7ff);
    bus.write16(at + 6, (y << 8) as u16);
}

/// Whether the vertical blank is on.
pub fn in_vblank(bus: &mut impl Bus) -> bool {
    bus.read16(TVSTAT) & TVSTAT_VBLANK != 0
}

/// Whether the console is a PAL one.
pub fn is_pal(bus: &mut impl Bus) -> bool {
    bus.read16(TVSTAT) & TVSTAT_PAL != 0
}

/// Makes the picture one bitmap: NBG0 alone, 512 pixels by 256 at the start of the chip's
/// memory, of which the screen's 320 by 224 show, with 256 colours through the first palette
/// or 32 768 of its own. Its pixels of value zero are drawn like the others.
///
/// The bitmap is in bank A, all of it for 32 768 colours, so bank A reads the bitmap in four
/// slots of each dot and nothing else is read.
pub fn show_bitmap(bus: &mut impl Bus, colours: Colours) {
    let (reads, idle) = (cycle::pattern([cycle::CELLS_N0, cycle::CELLS_N0, cycle::CELLS_N0, cycle::CELLS_N0, 15, 15, 15, 15]), 0xffff);
    bus.write16(TVMD, 0);
    bus.write16(RAMCTL, ramctl(ColourMode::Rgb555x1024, false, false, false));
    for (bank, (lower, upper)) in [reads, reads, (idle, idle), (idle, idle)].into_iter().enumerate() {
        bus.write16(CYCA0L + 4 * bank as u32, lower);
        bus.write16(CYCA0L + 4 * bank as u32 + 2, upper);
    }
    bus.write16(CHCTLA, chctla(&Screen::bitmap(colours, BitmapSize::B512x256), &Screen::cells(Colours::C16)));
    bus.write16(BMPNA, 0);
    bus.write16(MPOFN, mpofn(0, 0, 0, 0));
    set_scroll(bus, 0, 0, 0);
    // The zoom: one pixel of the bitmap for each of the screen, in the same two parts.
    bus.write16(SCXIN0 + 8, 1);
    bus.write16(SCXIN0 + 10, 0);
    bus.write16(SCXIN0 + 12, 1);
    bus.write16(SCXIN0 + 14, 0);
    bus.write16(CRAOFA, 0);
    bus.write16(PRINA, priorities(7, 0));
    bus.write16(BGON, bgon::N0 | bgon::N0_OPAQUE);
    bus.write16(TVMD, tvmd(true, Interlace::None, Lines::L224, Width::W320));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w16};

    #[test]
    fn the_mode_registers_pack_their_fields() {
        assert_eq!(tvmd(true, Interlace::None, Lines::L224, Width::W320), 0x8000);
        assert_eq!(tvmd(true, Interlace::Double, Lines::L240, Width::W704), 0x80d3);
        assert_eq!(tvmd(false, Interlace::Single, Lines::L256, Width::W352), 0x00a1);
        assert_eq!(ramctl(ColourMode::Rgb555x2048, false, true, true), 0x1300);
        assert_eq!(ramctl(ColourMode::Rgb888x1024, true, false, false), 0xa000);
        assert_eq!(cycle::pattern([0, 1, 4, 5, 0xc, 0xe, 0xf, 0xf]), (0x0145, 0xceff));
    }

    #[test]
    fn the_screens_pack_into_the_character_controls() {
        let bitmap = Screen::bitmap(Colours::Rgb555, BitmapSize::B512x256);
        let cells = Screen::cells(Colours::C256);
        assert_eq!(chctla(&bitmap, &cells), 0x1032);
        assert_eq!(chctla(&Screen { large_cells: true, ..cells }, &Screen::bitmap(Colours::C16, BitmapSize::B1024x512)), 0x0e11);
        assert_eq!(
            chctlb(
                &cells,
                &Screen { large_cells: true, ..Screen::cells(Colours::C16) },
                &Screen::bitmap(Colours::C2048, BitmapSize::B512x512)
            ),
            0x2612
        );
    }

    #[test]
    fn the_names_the_planes_and_the_priorities_pack() {
        assert_eq!(pncn(&Names::default()), 0);
        let names = Names { one_word: true, wide_number: true, priority: true, colour_calculation: true, palette: 5, number: 0x11 };
        assert_eq!(pncn(&names), 0xc3b1);
        assert_eq!(pattern_name(0x1234, 0x45, NAME_FLIP_H | NAME_PRIORITY), 0x6045_1234);
        assert_eq!(pattern_name(0x7fff, 0, NAME_FLIP_V | NAME_COLOUR_CALCULATION), 0x9000_7fff);
        assert_eq!(plsz(0, 1, 3, 1), 0x74);
        assert_eq!(mpofn(1, 2, 3, 4), 0x4321);
        assert_eq!(map(0x20, 0x21), 0x2120);
        assert_eq!(priorities(7, 3), 0x0307);
        assert_eq!(colour(31, 0, 1), 0x041f);
    }

    #[test]
    fn colours_scroll_and_the_back_colour_go_where_they_belong() {
        let mut bus = Fake::new();
        set_colours(&mut bus, 16, &[0x7fff, 0x001f]);
        set_back_colour(&mut bus, 0x7_fffe, 0x7c00);
        set_scroll(&mut bus, 1, 0x1_2345, 0x80);
        assert!(bus.wrote(&[
            w16(0x05f0_0020, 0x7fff),
            w16(0x05f0_0022, 0x001f),
            w16(0x05e7_fffe, 0x7c00),
            w16(0x05f8_00ac, 3),
            w16(0x05f8_00ae, 0xffff),
            w16(0x05f8_0080, 0x123),
            w16(0x05f8_0082, 0x4500),
            w16(0x05f8_0084, 0),
            w16(0x05f8_0086, 0x8000),
        ]));
        assert!(!in_vblank(&mut bus));
        bus.set16(TVSTAT, 9);
        assert!(in_vblank(&mut bus) && is_pal(&mut bus));
    }

    #[test]
    fn a_bitmap_screen_is_set_up_with_the_display_off_and_then_shown() {
        let mut bus = Fake::new();
        show_bitmap(&mut bus, Colours::C256);
        assert!(bus.wrote(&[
            w16(0x05f8_0000, 0),
            w16(0x05f8_000e, 0),
            w16(0x05f8_0010, 0x4444),
            w16(0x05f8_0012, 0xffff),
            w16(0x05f8_0014, 0x4444),
            w16(0x05f8_0016, 0xffff),
            w16(0x05f8_0018, 0xffff),
            w16(0x05f8_001a, 0xffff),
            w16(0x05f8_001c, 0xffff),
            w16(0x05f8_001e, 0xffff),
            w16(0x05f8_0028, 0x0012),
            w16(0x05f8_002c, 0),
            w16(0x05f8_003c, 0),
            w16(0x05f8_0070, 0),
            w16(0x05f8_0072, 0),
            w16(0x05f8_0074, 0),
            w16(0x05f8_0076, 0),
            w16(0x05f8_0078, 1),
            w16(0x05f8_007a, 0),
            w16(0x05f8_007c, 1),
            w16(0x05f8_007e, 0),
            w16(0x05f8_00e4, 0),
            w16(0x05f8_00f8, 7),
            w16(0x05f8_0020, 0x0101),
            w16(0x05f8_0000, 0x8000),
        ]));
        bus.clear_log();
        show_bitmap(&mut bus, Colours::Rgb555);
        assert_eq!(bus.writes()[10], w16(0x05f8_0028, 0x0032));
    }
}
