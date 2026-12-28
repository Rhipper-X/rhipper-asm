//! Where a pixel of a buffer is in the graphics synthesizer's memory. A buffer is rows of pages of
//! 8 KiB, a page 32 blocks and a block four columns, each in an order of its own that depends on
//! the format, so a program that writes in one format and reads in another finds what it expects.

use std::sync::LazyLock;

pub(super) const PSMCT24: u32 = 0x01;
pub(super) const PSMCT16: u32 = 0x02;
pub(super) const PSMCT16S: u32 = 0x0a;
pub(super) const PSMT8: u32 = 0x13;
pub(super) const PSMT4: u32 = 0x14;
/// Indices in the byte a 24-bit pixel leaves free: the whole of it, and either half.
pub(super) const PSMT8H: u32 = 0x1b;
pub(super) const PSMT4HL: u32 = 0x24;
pub(super) const PSMT4HH: u32 = 0x2c;
pub(super) const PSMZ24: u32 = 0x31;
pub(super) const PSMZ16: u32 = 0x32;
pub(super) const PSMZ16S: u32 = 0x3a;

/// The bits of data a pixel of `format` is.
pub(super) fn bits_of(format: u32) -> usize {
    match format & 0x3f {
        PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S => 16,
        PSMT8 | PSMT8H => 8,
        PSMT4 | PSMT4HL | PSMT4HH => 4,
        PSMCT24 | PSMZ24 => 24,
        _ => 32,
    }
}

/// The word of a column's sixteen that holds the pixel at (`x`, `y`) of its 8 by 2.
fn word(x: usize, y: usize) -> usize {
    (x & 1) | (y & 1) << 1 | (x & 6) << 1
}

/// The word, with the turn the narrow formats take: every other pair of lines, starting with the
/// other pair in every other column, has its halves exchanged.
fn turned(x: usize, y: usize) -> usize {
    word(x & 7 ^ ((y >> 1 ^ y >> 2) & 1) << 2, y)
}

/// The byte of the pixel at (`x`, `y`) of the buffer at the byte `base`, `stride` pixels wide, and
/// for a pixel of half a byte whether it is the upper half.
#[inline]
pub(super) fn place(format: u32, base: usize, stride: usize, x: usize, y: usize) -> (usize, bool) {
    let format = format & 0x3f;
    let table = &TABLES[format as usize];
    let pages = (stride / 64) >> u32::from(table.across == 7);
    // The narrow formats' pages are as wide as two of the others'.
    let page = (y >> table.down) * pages.max(1) + (x >> table.across);
    let at = table.at[(y & (1 << table.down) - 1) << table.across | x & (1 << table.across) - 1];
    (base + page * 8192 + usize::from(at >> 1), at & 1 != 0)
}

/// A row of a buffer: where its first page starts, and its line of the pages.
pub(super) struct Row {
    base: usize,
    across: u32,
    line: &'static [u16],
}

/// The row `y` of the buffer at the byte `base`, `stride` pixels wide.
pub(super) fn row(format: u32, base: usize, stride: usize, y: usize) -> Row {
    let table = &TABLES[(format & 0x3f) as usize];
    let pages = (stride / 64) >> u32::from(table.across == 7);
    let from = (y & ((1 << table.down) - 1)) << table.across;
    Row { base: base + (y >> table.down) * pages.max(1) * 8192, across: table.across, line: &table.at[from..from + (1 << table.across)] }
}

impl Row {
    /// The byte of the pixel `x`, and whether it is in the upper half.
    #[inline]
    pub(super) fn at(&self, x: usize) -> (usize, bool) {
        let at = self.line[x & (self.line.len() - 1)];
        (self.base + (x >> self.across) * 8192 + usize::from(at >> 1), at & 1 != 0)
    }
}

/// The places of a page's pixels, each with its half in the lowest bit, and how many pixels a
/// page is across and down, as powers of two.
struct Table {
    across: u32,
    down: u32,
    at: Vec<u16>,
}

static TABLES: LazyLock<Vec<Table>> = LazyLock::new(|| {
    (0..64)
        .map(|format| {
            let (across, down) = match format {
                PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S => (6, 6),
                PSMT8 => (7, 6),
                PSMT4 => (7, 7),
                _ => (6, 5),
            };
            let pixels = (0..1usize << down).flat_map(|y| (0..1usize << across).map(move |x| (x, y)));
            let at = pixels.map(|(x, y)| within(format, x, y)).map(|(at, high)| (at as u16) << 1 | u16::from(high)).collect();
            Table { across, down, at }
        })
        .collect()
});

/// The tables for a shader: a word for each format (where its table starts, its page's size as
/// powers of two from the bits 16 and 20 on, a pixel's bits from 24 on), then the tables.
pub(super) fn table() -> Vec<u32> {
    let (mut formats, mut places) = (Vec::new(), Vec::<u32>::new());
    let mut starts: Vec<(usize, usize)> = Vec::new();
    for (format, table) in TABLES.iter().enumerate() {
        // Most formats have the same order.
        let start = starts.iter().find(|(other, _)| TABLES[*other].at == table.at).map_or(places.len(), |(_, start)| *start);
        if start == places.len() {
            starts.push((format, start));
            places.extend(table.at.iter().map(|at| u32::from(*at)));
        }
        assert!(start < 1 << 16, "the tables' starts are of sixteen bits");
        formats.push(start as u32 | table.across << 16 | table.down << 20 | (bits_of(format as u32) as u32) << 24);
    }
    formats.extend(places);
    formats
}

/// The byte of a page that holds its pixel at (`x`, `y`), and whether it is in the upper half.
fn within(format: u32, x: usize, y: usize) -> (usize, bool) {
    // The depth formats have the same pages with their blocks in another order.
    let depth = if format & 0x30 == 0x30 { 24 } else { 0 };
    let bit = |value: usize, n: usize| value >> n & 1;
    let (block, within, high) = match format {
        PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S => {
            let (bx, by) = (x >> 4, y >> 3);
            let block = if format & 8 == 0 {
                bit(by, 0) | bit(bx, 0) << 1 | bit(by, 1) << 2 | bit(bx, 1) << 3 | bit(by, 2) << 4
            } else {
                bit(by, 0) | bit(bx, 0) << 1 | bit(by, 2) << 2 | bit(by, 1) << 3 | bit(bx, 1) << 4
            };
            let within = word(x, y) * 4 + bit(x, 3) * 2 + (y >> 1 & 3) * 64;
            (block, within, false)
        }
        PSMT8 => {
            let (bx, by) = (x >> 4, y >> 4);
            let block = bit(bx, 0) | bit(by, 0) << 1 | bit(bx, 1) << 2 | bit(by, 1) << 3 | bit(bx, 2) << 4;
            let within = turned(x, y) * 4 + bit(x, 3) * 2 + bit(y, 1) + (y >> 2 & 3) * 64;
            (block, within, false)
        }
        PSMT4 => {
            let (bx, by) = (x >> 5, y >> 4);
            let block = bit(by, 0) | bit(bx, 0) << 1 | bit(by, 1) << 2 | bit(bx, 1) << 3 | bit(by, 2) << 4;
            let nibble = turned(x, y) * 8 + (x >> 3 & 3) * 2 + bit(y, 1);
            (block, nibble / 2 + (y >> 2 & 3) * 64, nibble & 1 != 0)
        }
        _ => {
            let (bx, by) = (x >> 3, y >> 3);
            let block = bit(bx, 0) | bit(by, 0) << 1 | bit(bx, 1) << 2 | bit(by, 1) << 3 | bit(bx, 2) << 4;
            let top = if matches!(format, PSMT8H | PSMT4HL | PSMT4HH) { 3 } else { 0 };
            (block, word(x, y) * 4 + (y >> 1 & 3) * 64 + top, format == PSMT4HH)
        }
    };
    ((block ^ depth) * 256 + within, high)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pixel_of_a_page_has_a_place_of_its_own() {
        for (format, width, height) in [
            (0, 64, 32),
            (0x30, 64, 32),
            (PSMCT16, 64, 64),
            (PSMCT16S, 64, 64),
            (PSMZ16, 64, 64),
            (PSMZ16S, 64, 64),
            (PSMT8, 128, 64),
            (PSMT4, 128, 128),
        ] {
            let mut places: Vec<_> = (0..height).flat_map(|y| (0..width).map(move |x| place(format, 0, 128, x, y))).collect();
            assert!(places.iter().all(|(at, _)| *at < 8192), "{format:#x}");
            places.sort_unstable();
            places.dedup();
            assert_eq!(places.len(), width * height, "{format:#x}");
        }
    }

    #[test]
    fn the_orders_are_the_hardwares() {
        // The first line of a block of 32 bits, and the third, which is the second column.
        assert_eq!([0, 1, 2, 7].map(|x| place(0, 0, 64, x, 0).0 / 4), [0, 1, 4, 13]);
        assert_eq!(place(0, 0, 64, 0, 2).0, 64);
        // An eight-bit block's third line starts in the middle of its words.
        assert_eq!([(0, 0), (1, 0), (8, 0), (0, 2), (0, 4), (0, 6)].map(|(x, y)| place(PSMT8, 0, 128, x, y).0), [0, 4, 2, 33, 96, 65]);
        // The blocks: the right half of a page is the second half of its memory.
        assert_eq!(place(0, 0, 64, 32, 0).0, 16 * 256);
        assert_eq!(place(0x30, 0, 64, 0, 0).0, 24 * 256);
        assert_eq!(place(PSMCT16S, 0, 64, 32, 0).0, 16 * 256);
    }
}
