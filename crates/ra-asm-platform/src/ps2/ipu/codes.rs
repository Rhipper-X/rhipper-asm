//! The variable-length codes of an MPEG video stream, from the annex B of its standard (ISO/IEC
//! 13818-2), and the two orders a block's coefficients come in.

use std::sync::LazyLock;

/// The code that ends a block, and the one before a coefficient written out.
pub(super) const END: u16 = 0xffff;
pub(super) const ESCAPE: u16 = 0xfffe;

/// A table of codes, by the bits that follow in the stream.
pub(super) struct Codes {
    /// The length of its longest code.
    pub(super) longest: usize,
    /// The value and the length of the code that some bits start with; a length of zero for bits
    /// that start with none.
    by_bits: Vec<(u16, u8)>,
}

/// Codes of one length whose numbers follow one another: the length, the first, and the values.
type Run<'a> = (u8, u32, &'a [u16]);

impl Codes {
    fn new(runs: &[Run]) -> Self {
        let longest = runs.iter().map(|run| usize::from(run.0)).max().unwrap_or(0);
        let mut by_bits = vec![(0, 0); 1 << longest];
        for &(length, first, values) in runs {
            let under = longest - usize::from(length);
            for (n, value) in values.iter().enumerate() {
                let from = (first as usize + n) << under;
                by_bits[from..from + (1 << under)].fill((*value, length));
            }
        }
        Self { longest, by_bits }
    }

    pub(super) fn of(&self, bits: u32) -> (u16, u8) {
        self.by_bits[bits as usize]
    }
}

pub(super) struct Tables {
    /// The way to the next macroblock (table B.1).
    pub(super) increment: Codes,
    /// A macroblock's type in the three kinds of picture (B.2 to B.4).
    pub(super) types: [Codes; 3],
    /// Which of a macroblock's blocks there are (B.9).
    pub(super) pattern: Codes,
    /// A motion's size, its sign apart (B.10), and the small one of dual prime (B.11).
    pub(super) motion: Codes,
    pub(super) dual: Codes,
    /// The size of a first coefficient, of brightness and of colour (B.12, B.13).
    pub(super) sizes: [Codes; 2],
    /// A run and a level, their sign apart (B.14, B.15).
    pub(super) coefficients: [Codes; 2],
    /// Where in a block each coefficient belongs: the zigzag, and the order for fields.
    pub(super) orders: [[u8; 64]; 2],
}

/// A run of zeros and the level after it.
const fn after(run: u16, level: u16) -> u16 {
    run << 8 | level
}

pub(super) static CODES: LazyLock<Tables> = LazyLock::new(|| {
    let after = |pairs: &[(u16, u16)]| pairs.iter().map(|&(run, level)| after(run, level)).collect::<Vec<_>>();
    // The long codes are the same in both tables.
    let twelve = [
        (0, 11),
        (8, 2),
        (4, 3),
        (0, 10),
        (2, 4),
        (7, 2),
        (21, 1),
        (20, 1),
        (0, 9),
        (19, 1),
        (18, 1),
        (1, 5),
        (3, 3),
        (0, 8),
        (6, 2),
        (17, 1),
    ];
    let thirteen = [
        (10, 2),
        (9, 2),
        (5, 3),
        (3, 4),
        (2, 5),
        (1, 7),
        (1, 6),
        (0, 15),
        (0, 14),
        (0, 13),
        (0, 12),
        (26, 1),
        (25, 1),
        (24, 1),
        (23, 1),
        (22, 1),
    ];
    let fourteen: Vec<_> = (16..=31).rev().map(|level| (0, level)).collect();
    let fifteen: Vec<_> = (32..=40).rev().map(|level| (0, level)).chain((8..=14).rev().map(|level| (1, level))).collect();
    let sixteen = [
        (1, 18),
        (1, 17),
        (1, 16),
        (1, 15),
        (6, 3),
        (16, 2),
        (15, 2),
        (14, 2),
        (13, 2),
        (12, 2),
        (11, 2),
        (31, 1),
        (30, 1),
        (29, 1),
        (28, 1),
        (27, 1),
    ];
    let long = [(12, after(&twelve)), (13, after(&thirteen)), (14, after(&fourteen)), (15, after(&fifteen)), (16, after(&sixteen))];
    let coefficients = |short: &[(u8, u32, &[(u16, u16)])], end: Run| {
        let short: Vec<_> = short.iter().map(|&(length, first, pairs)| (length, first, after(pairs))).collect();
        let runs = short.iter().map(|(length, first, values)| (*length, *first, values.as_slice()));
        let long = long.iter().map(|(length, values)| (*length, 16, values.as_slice()));
        Codes::new(&runs.chain(long).chain([end, (6, 1, &[ESCAPE][..])]).collect::<Vec<_>>())
    };
    let down = |from: u16, to: u16| (to..=from).rev().collect::<Vec<_>>();
    Tables {
        increment: Codes::new(&[
            (1, 1, &[1]),
            (3, 2, &[3, 2]),
            (4, 2, &[5, 4]),
            (5, 2, &[7, 6]),
            (7, 6, &[9, 8]),
            (8, 6, &down(15, 10)),
            (10, 18, &down(21, 16)),
            (11, 24, &down(33, 22)),
            // The escape, which stands for 33 more.
            (11, 8, &[35]),
        ]),
        types: [
            Codes::new(&[(1, 1, &[1]), (2, 1, &[17])]),
            Codes::new(&[(1, 1, &[10]), (2, 1, &[2]), (3, 1, &[8]), (5, 1, &[18, 26, 1]), (6, 1, &[17])]),
            Codes::new(&[(2, 2, &[12, 14]), (3, 2, &[4, 6]), (4, 2, &[8, 10]), (5, 2, &[30, 1]), (6, 1, &[17, 22, 26])]),
        ],
        pattern: Codes::new(&[
            (3, 7, &[0x3c]),
            (4, 10, &[0x20, 0x10, 0x08, 0x04]),
            (5, 8, &[0x3e, 0x02, 0x3d, 0x01, 0x38, 0x34, 0x2c, 0x1c, 0x28, 0x14, 0x30, 0x0c]),
            (6, 12, &[0x3f, 0x03, 0x24, 0x18]),
            (7, 16, &[0x22, 0x12, 0x0a, 0x06, 0x21, 0x11, 0x09, 0x05]),
            (8, 4, &[0x3a, 0x36, 0x2e, 0x1e, 0x39, 0x35, 0x2d, 0x1d, 0x26, 0x1a, 0x25, 0x19, 0x2b, 0x17, 0x33, 0x0f]),
            (8, 20, &[0x2a, 0x16, 0x32, 0x0e, 0x29, 0x15, 0x31, 0x0d, 0x23, 0x13, 0x0b, 0x07]),
            (9, 1, &[0x00, 0x27, 0x1b, 0x3b, 0x37, 0x2f, 0x1f]),
        ]),
        motion: Codes::new(&[
            (1, 1, &[0]),
            (2, 1, &[1]),
            (3, 1, &[2]),
            (4, 1, &[3]),
            (6, 3, &[4]),
            (7, 3, &[7, 6, 5]),
            (9, 9, &[10, 9, 8]),
            (10, 12, &down(16, 11)),
        ]),
        dual: Codes::new(&[(1, 0, &[0]), (2, 2, &[1, 0xffff])]),
        sizes: [
            Codes::new(&[
                (2, 0, &[1, 2]),
                (3, 4, &[0, 3, 4]),
                (4, 14, &[5]),
                (5, 30, &[6]),
                (6, 62, &[7]),
                (7, 126, &[8]),
                (8, 254, &[9]),
                (9, 510, &[10, 11]),
            ]),
            Codes::new(&[
                (2, 0, &[0, 1, 2]),
                (3, 6, &[3]),
                (4, 14, &[4]),
                (5, 30, &[5]),
                (6, 62, &[6]),
                (7, 126, &[7]),
                (8, 254, &[8]),
                (9, 510, &[9]),
                (10, 1022, &[10, 11]),
            ]),
        ],
        coefficients: [
            coefficients(
                &[
                    (2, 3, &[(0, 1)]),
                    (3, 3, &[(1, 1)]),
                    (4, 4, &[(0, 2), (2, 1)]),
                    (5, 5, &[(0, 3), (4, 1), (3, 1)]),
                    (6, 4, &[(7, 1), (6, 1), (1, 2), (5, 1)]),
                    (7, 4, &[(2, 2), (9, 1), (0, 4), (8, 1)]),
                    (8, 32, &[(13, 1), (0, 6), (12, 1), (11, 1), (3, 2), (1, 3), (0, 5), (10, 1)]),
                    (10, 8, &[(16, 1), (5, 2), (0, 7), (2, 3), (1, 4), (15, 1), (14, 1), (4, 2)]),
                ],
                (2, 2, &[END]),
            ),
            coefficients(
                &[
                    (2, 2, &[(0, 1)]),
                    (3, 2, &[(1, 1)]),
                    (3, 6, &[(0, 2)]),
                    (4, 7, &[(0, 3)]),
                    (5, 5, &[(2, 1), (1, 2), (3, 1)]),
                    (5, 28, &[(0, 4), (0, 5)]),
                    (6, 4, &[(0, 7), (0, 6), (4, 1), (5, 1)]),
                    (7, 4, &[(7, 1), (8, 1), (6, 1), (2, 2)]),
                    (7, 120, &[(9, 1), (1, 3), (10, 1), (0, 8), (0, 9)]),
                    (8, 32, &[(1, 5), (11, 1), (0, 11), (0, 10), (13, 1), (12, 1), (3, 2), (1, 4)]),
                    (8, 250, &[(0, 12), (0, 13), (2, 3), (4, 2), (0, 14), (0, 15)]),
                    (9, 4, &[(5, 2), (14, 1)]),
                    (9, 7, &[(15, 1)]),
                    (10, 12, &[(2, 4), (16, 1)]),
                ],
                (4, 6, &[END]),
            ),
        ],
        orders: [zigzag(), FIELDS],
    }
});

/// Along the diagonals, one way and then the other.
fn zigzag() -> [u8; 64] {
    let mut at: [u8; 64] = std::array::from_fn(|n| n as u8);
    at.sort_by_key(|n| {
        let (row, column) = (n / 8, n % 8);
        let diagonal = row + column;
        (diagonal, if diagonal % 2 == 0 { column } else { row })
    });
    at
}

/// The order of a picture whose two fields differ: down the columns first.
const FIELDS: [u8; 64] = [
    0, 8, 16, 24, 1, 9, 2, 10, 17, 25, 32, 40, 48, 56, 57, 49, 41, 33, 26, 18, 3, 11, 4, 12, 19, 27, 34, 42, 50, 58, 35, 43, 51, 59, 20,
    28, 5, 13, 6, 14, 21, 29, 36, 44, 52, 60, 37, 45, 53, 61, 22, 30, 7, 15, 23, 31, 38, 46, 54, 62, 39, 47, 55, 63,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// No code is the start of another, and every order names every place once.
    #[test]
    fn the_tables_hold_together() {
        assert_eq!(zigzag()[..10], [0, 1, 8, 16, 9, 2, 3, 10, 17, 24]);
        for order in &CODES.orders {
            let mut places = *order;
            places.sort_unstable();
            assert!(places.iter().enumerate().all(|(n, place)| n == usize::from(*place)));
        }
        for table in &CODES.coefficients {
            let codes = |length: u8| table.by_bits.iter().filter(|(_, l)| *l == length).count() >> (table.longest - usize::from(length));
            assert_eq!([12, 13, 14, 15, 16].map(codes), [16; 5]);
        }
        assert_eq!(CODES.increment.of(8), (35, 11));
        assert_eq!(CODES.sizes[0].by_bits.iter().filter(|(_, length)| *length == 0).count(), 0);
    }
}
