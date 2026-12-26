//! The PlayStation's macroblock decoder: the pictures of a video come to it as run-length coded
//! coefficients of 8 by 8 blocks, and leave it as pixels. A command word says what follows (the
//! macroblocks to decode, the two quantization tables, the table of the inverse transform), the
//! words after it are its data, and what it decodes is read back, a word at a time or by DMA.
//!
//! A colour macroblock is six blocks, the two halved colour differences and four of brightness,
//! and decodes to 16 by 16 pixels of 15 or 24 bits; a monochrome one is one block of 8 by 8
//! pixels of 4 or 8 bits. A block decodes as soon as its last word is written, and a block of
//! brightness is read back as its own 8 by 8 pixels; the DMA channel takes a whole macroblock
//! line by line.

use std::collections::VecDeque;

/// The word that ends a block, and pads the data after the last one.
const END: u16 = 0xfe00;

/// Where the coefficients of a block lie in the order they come in.
const ZIGZAG: [u8; 64] = [
    0, 1, 5, 6, 14, 15, 27, 28, 2, 4, 7, 13, 16, 26, 29, 42, 3, 8, 12, 17, 25, 30, 41, 43, 9, 11, 18, 24, 31, 40, 44, 53, 10, 19, 23, 32,
    39, 45, 52, 54, 20, 22, 33, 38, 46, 51, 55, 60, 21, 34, 37, 47, 50, 56, 59, 61, 35, 36, 48, 49, 57, 58, 62, 63,
];

/// The table of the inverse transform every program sends: the cosines, in 1.15 fixed point.
const SCALE: [u16; 64] = [
    0x5a82, 0x5a82, 0x5a82, 0x5a82, 0x5a82, 0x5a82, 0x5a82, 0x5a82, 0x7d8a, 0x6a6d, 0x471c, 0x18f8, 0xe707, 0xb8e3, 0x9592, 0x8275, 0x7641,
    0x30fb, 0xcf04, 0x89be, 0x89be, 0xcf04, 0x30fb, 0x7641, 0x6a6d, 0xe707, 0x8275, 0xb8e3, 0x471c, 0x7d8a, 0x18f8, 0x9592, 0x5a82, 0xa57d,
    0xa57d, 0x5a82, 0x5a82, 0xa57d, 0xa57d, 0x5a82, 0x471c, 0x8275, 0x18f8, 0x6a6d, 0x9592, 0xe707, 0x7d8a, 0xb8e3, 0x30fb, 0x89be, 0x7641,
    0xcf04, 0xcf04, 0x7641, 0x89be, 0x30fb, 0x18f8, 0xb8e3, 0x6a6d, 0x8275, 0x7d8a, 0x9592, 0x471c, 0xe707,
];

/// What the data after a command word is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    None,
    Decode,
    /// The brightness's quantization table, and the colour's after it when set.
    Quantization(bool),
    Scale,
}

pub struct Mdec {
    command: Command,
    /// The command's bits the status register shows: the depth, the sign, the fifteenth bit.
    format: u32,
    /// The words of the command's data still to come, and those that came.
    remaining: u32,
    /// No word came since power-on, when the status's count reads zero rather than none.
    fresh: bool,
    /// The data of a table command, kept until its last word.
    data: Vec<u8>,
    /// The halfwords of a decode command not yet a whole block.
    pending: Vec<u16>,
    /// The block of a colour macroblock that comes next: 0 and 1 the colour differences,
    /// 2 to 5 the brightness.
    stage: usize,
    /// The colour differences of the macroblock at work.
    cr: [i16; 64],
    cb: [i16; 64],
    /// A block of brightness of the command was decoded: until then the status says block 4.
    put_out: bool,
    /// The bytes read since the command began, for where a macroblock starts.
    served: usize,
    /// The quantization tables of the brightness and of the colour, and the transform's.
    luma: [u8; 64],
    chroma: [u8; 64],
    scale: [i16; 64],
    /// What was decoded and not yet read.
    out: VecDeque<u8>,
    /// The control register's two request enables.
    control: u32,
    /// Where a coefficient of a block goes, by the order it comes in.
    places: [u8; 64],
}

impl Default for Mdec {
    fn default() -> Self {
        let mut places = [0; 64];
        for (place, order) in ZIGZAG.iter().enumerate() {
            places[usize::from(*order)] = place as u8;
        }
        Self {
            command: Command::None,
            format: 0,
            remaining: 0,
            fresh: true,
            data: Vec::new(),
            pending: Vec::new(),
            stage: 0,
            cr: [0; 64],
            cb: [0; 64],
            put_out: false,
            served: 0,
            luma: [0; 64],
            chroma: [0; 64],
            scale: SCALE.map(u16::cast_signed),
            out: VecDeque::new(),
            control: 0,
            places,
        }
    }
}

/// The cycles a block takes the decoder: a picture of 320 by 240, 1800 blocks, thirty times a
/// second with a quarter of the time to spare.
const BLOCK: u64 = 448;

fn signed10(word: u16) -> i32 {
    (i32::from(word) << 22) >> 22
}

/// A coefficient `ci` by its quantization `q`, in halves; the first of a block is not divided by
/// eight. Any other that comes out even is made odd toward zero, as MPEG-1 has it, which the
/// console does in halves. A quantization of zero takes the coefficient twice as it is.
fn dequantize(ci: i32, q: i32, first: bool) -> i32 {
    let value = if q == 0 {
        ci * 4
    } else if first {
        ci * q * 2
    } else {
        let halves = (ci * q * 2) >> 3;
        if halves & 1 == 0 { halves - halves.signum() } else { halves }
    };
    value.clamp(-0x800, 0x7ff)
}

/// A pixel's red, green and blue as signed bytes, from its brightness `y` and colour differences
/// `cb` and `cr`: each difference weighed in 256ths and rounded to the nearest unit, green's two
/// products with their low bits cut first, as the console's sums come out; each channel cut to
/// nine bits and held to a signed byte.
fn rgb(y: i32, cb: i32, cr: i32) -> [i32; 3] {
    let held = |value: i32| ((value << 23) >> 23).clamp(-128, 127);
    let red = (359 * cr + 0x80) >> 8;
    let green = (((-88 * cb) & !0x1f) + ((-183 * cr) & !0x07) + 0x80) >> 8;
    let blue = (454 * cb + 0x80) >> 8;
    [held(y + red), held(y + green), held(y + blue)]
}

impl Mdec {
    /// The status register: nothing to read, a command at work, the requests the control
    /// register enabled, the format, the block the decoder is at, and the count of the data
    /// words still to come, less one.
    pub fn status(&self) -> u32 {
        let busy = self.command != Command::None;
        let mut status = u32::from(self.out.is_empty()) << 31 | u32::from(busy) << 29 | self.format << 23;
        status |= u32::from(self.control & 2 != 0 && self.remaining > 0) << 28;
        status |= u32::from(self.control & 1 != 0 && !self.out.is_empty()) << 27;
        // The blocks count 0 to 3 for brightness, 4 and 5 for the colour differences; the
        // console shows 4 until the command's first block of brightness is out, and always
        // for a monochrome one.
        let colour = self.command == Command::Decode && (self.format >> 2) & 3 >= 2;
        let block = if colour && self.put_out { [4, 5, 0, 1, 2, 3][self.stage] } else { 4 };
        status |= block << 16;
        if self.fresh { status } else { status | (self.remaining.wrapping_sub(1) & 0xffff) }
    }

    /// A write of the control register: a reset, or the two request enables.
    pub fn control(&mut self, value: u32) {
        if value & (1 << 31) != 0 {
            (self.command, self.format, self.remaining) = (Command::None, 0, 0);
            self.data.clear();
            self.pending.clear();
            self.out.clear();
            (self.stage, self.put_out, self.served) = (0, false, 0);
        }
        self.control = (value >> 29) & 3;
    }

    /// A word to the decoder: a command, or the next word of the data of the one at work.
    pub fn write(&mut self, word: u32) {
        crate::meter::add(super::meters::DECODED, 1);
        self.fresh = false;
        if self.command == Command::None {
            self.format = (word >> 25) & 0xf;
            (self.command, self.remaining) = match word >> 29 {
                1 => (Command::Decode, word & 0xffff),
                2 => (Command::Quantization(word & 1 != 0), if word & 1 != 0 { 32 } else { 16 }),
                3 => (Command::Scale, 32),
                _ => (Command::None, 0),
            };
            self.data.clear();
            self.pending.clear();
            (self.stage, self.put_out, self.served) = (0, false, 0);
            if self.remaining == 0 {
                self.command = Command::None;
            }
            return;
        }
        self.remaining -= 1;
        if self.command == Command::Decode {
            self.pending.extend([word as u16, (word >> 16) as u16]);
            self.decode();
            if self.remaining == 0 {
                // A block the data leaves unfinished is never decoded.
                self.command = Command::None;
                self.pending.clear();
            }
            return;
        }
        self.data.extend_from_slice(&word.to_le_bytes());
        if self.remaining > 0 {
            return;
        }
        let data = std::mem::take(&mut self.data);
        match std::mem::replace(&mut self.command, Command::None) {
            Command::Quantization(colour) => {
                self.luma.copy_from_slice(&data[..64]);
                if colour {
                    self.chroma.copy_from_slice(&data[64..128]);
                }
            }
            Command::Scale => {
                for (entry, bytes) in self.scale.iter_mut().zip(data.chunks_exact(2)) {
                    *entry = i16::from_le_bytes([bytes[0], bytes[1]]);
                }
            }
            Command::Decode | Command::None => {}
        }
    }

    /// A word of what was decoded, zeros once it is all read.
    pub fn read(&mut self) -> u32 {
        let mut bytes = [0; 4];
        for byte in &mut bytes {
            *byte = self.out.pop_front().unwrap_or(0);
        }
        self.served += 4;
        u32::from_le_bytes(bytes)
    }

    /// A word of what was decoded as the DMA channel takes it: a colour macroblock comes line
    /// by line over its 16 by 16 pixels, where the port gives its four blocks one after another.
    pub fn read_dma(&mut self) -> u32 {
        let depth = match (self.format >> 2) & 3 {
            2 => 3,
            3 => 2,
            _ => 0,
        };
        let size = depth * 256;
        if depth != 0 && self.served.is_multiple_of(size) && self.out.len() >= size {
            let blocks: Vec<u8> = self.out.drain(..size).collect();
            for pixel in (0..256).rev() {
                let (x, line) = (pixel % 16, pixel / 16);
                let at = ((line / 8) * 2 + x / 8) * 64 + (line % 8) * 8 + x % 8;
                for byte in blocks[at * depth..(at + 1) * depth].iter().rev() {
                    self.out.push_front(*byte);
                }
            }
        }
        self.read()
    }

    /// The cycles the decoder works on a word it puts out in the format at work: a block of 64
    /// samples takes it [`BLOCK`], and a colour macroblock is six of them.
    pub fn word_time(&self) -> u64 {
        match (self.format >> 2) & 3 {
            0 => BLOCK / 8,
            1 => BLOCK / 16,
            2 => 6 * BLOCK / 192,
            _ => 6 * BLOCK / 128,
        }
    }

    /// The first block of `words`, the end words before it skipped: its coefficients by the
    /// quantization `table` and the block's own scale, in their places, through the inverse
    /// transform, and the count of the words it took. A block ends at its end word or at its
    /// last coefficient; `None` while its words have not all come.
    fn block(&self, words: &[u16], table: &[u8; 64]) -> Option<([i16; 64], usize)> {
        let start = words.iter().position(|word| *word != END)?;
        let first = words[start];
        let scale = i32::from(first >> 10);
        // A scale of zero is the block as it is: no table, no reordering.
        let place = |k: usize| if scale == 0 { k } else { usize::from(self.places[k]) };
        let mut coefficients = [0i32; 64];
        coefficients[place(0)] = dequantize(signed10(first), if scale == 0 { 0 } else { i32::from(table[0]) }, true);
        let mut k = 0;
        for (i, &word) in words.iter().enumerate().skip(start + 1) {
            if word != END {
                k += usize::from(word >> 10) + 1;
                if k < 64 {
                    coefficients[place(k)] = dequantize(signed10(word), i32::from(table[k]) * scale, false);
                }
            }
            if word == END || k >= 63 {
                return Some((self.transform(&coefficients), i + 1));
            }
        }
        None
    }

    /// The inverse transform: the table, an eighth of what was sent, over the columns and then
    /// over the rows. The first keeps three bits of fraction, the second rounds them off; what
    /// each cuts from its products and sums on the way is what comes nearest the console's
    /// pictures, not known to be its circuit. A sample is cut to nine bits and held to a signed
    /// byte.
    fn transform(&self, block: &[i32; 64]) -> [i16; 64] {
        let table = self.scale.map(|entry| (i32::from(entry) + 4) >> 3);
        let mut columns = [0i32; 64];
        for y in 0..8 {
            for x in 0..8 {
                let sum: i32 = (0..8).map(|v| (block[v * 8 + x] * table[v * 8 + y]) >> 7).sum();
                columns[y * 8 + x] = sum >> 4;
            }
        }
        let mut out = [0i16; 64];
        for y in 0..8 {
            for x in 0..8 {
                let sum: i32 = (0..8).map(|u| (columns[y * 8 + u] * table[u * 8 + x]) >> 9).sum();
                let sample = (sum / 8 + 8) >> 4;
                out[y * 8 + x] = ((sample << 23) >> 23).clamp(-128, 127) as i16;
            }
        }
        out
    }

    /// Decodes the blocks the command's data holds whole so far into what is read back.
    fn decode(&mut self) {
        let started = crate::profile::start();
        self.decode_blocks();
        crate::profile::end(crate::profile::Part::Decode, started);
    }

    fn decode_blocks(&mut self) {
        let (depth, signed, mask) = ((self.format >> 2) & 3, self.format & 2 != 0, self.format & 1 != 0);
        let flip = if signed { 0 } else { 0x80 };
        loop {
            let table = if depth >= 2 && self.stage < 2 { self.chroma } else { self.luma };
            let Some((block, used)) = self.block(&self.pending, &table) else { break };
            self.pending.drain(..used);
            if depth < 2 {
                // Monochrome: a block of brightness, a pixel a nibble or a byte.
                if depth == 1 {
                    self.out.extend(block.map(|sample| (sample as u8) ^ flip));
                } else {
                    // Four bits are the sample rounded to sixteenths, not its upper half.
                    let nibbles = block.map(|sample| (((sample + 8) >> 4).clamp(-8, 7) as u8 & 0xf) ^ (flip >> 4));
                    self.out.extend(nibbles.as_chunks::<2>().0.iter().map(|pair| pair[0] | pair[1] << 4));
                }
                continue;
            }
            match self.stage {
                0 => self.cr = block,
                1 => self.cb = block,
                stage => {
                    // A block of brightness is a quarter of the macroblock, given out as it is.
                    let quarter = stage - 2;
                    let (left, top) = ((quarter & 1) * 8, (quarter >> 1) * 8);
                    for row in 0..8 {
                        for column in 0..8 {
                            let (x, line) = (left + column, top + row);
                            let (cr, cb) = (i32::from(self.cr[x / 2 + line / 2 * 8]), i32::from(self.cb[x / 2 + line / 2 * 8]));
                            let [r, g, b] = rgb(i32::from(block[column + row * 8]), cb, cr);
                            if depth == 2 {
                                self.out.extend([r, g, b].map(|channel| (channel as u8) ^ flip));
                            } else {
                                // Five bits are the unsigned byte rounded to eighths, the sign
                                // their top bit turned over.
                                let sign = if signed { 0x10 } else { 0 };
                                let five = |channel: i32| ((u16::from((channel as u8) ^ 0x80) + 4) >> 3).min(31) ^ sign;
                                let pixel = five(r) | five(g) << 5 | five(b) << 10 | u16::from(mask) << 15;
                                self.out.extend(pixel.to_le_bytes());
                            }
                        }
                    }
                    self.put_out = true;
                }
            }
            self.stage = (self.stage + 1) % 6;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status register as a reset leaves it: nothing to give, no command.
    const IDLE: u32 = 0x8004_0000;

    /// A decoder with flat quantization tables and the transform's own table sent, as a
    /// program sets one up.
    fn decoder() -> Mdec {
        let mut mdec = Mdec::default();
        mdec.control(1 << 31);
        mdec.write(0x4000_0001);
        for _ in 0..32 {
            mdec.write(0x0101_0101);
        }
        mdec.write(0x6000_0000);
        for pair in SCALE.chunks_exact(2) {
            mdec.write(u32::from(pair[0]) | u32::from(pair[1]) << 16);
        }
        mdec
    }

    #[test]
    fn the_status_counts_the_data_words_down_and_says_what_is_to_read() {
        let mut mdec = Mdec::default();
        mdec.control(1 << 31);
        assert_eq!(mdec.status(), IDLE, "no word since power-on: the count reads zero");
        mdec.write(0x4000_0001);
        assert_eq!(mdec.status() & 0x2000_ffff, 0x2000_001f, "busy, thirty-two words to come");
        for _ in 0..32 {
            mdec.write(0x0202_0202);
        }
        assert_eq!(mdec.status(), IDLE | 0xffff);
        assert_eq!((mdec.luma[63], mdec.chroma[0]), (2, 2));
    }

    #[test]
    fn a_block_of_its_first_coefficient_alone_is_flat() {
        let mut mdec = decoder();
        // Monochrome at eight bits, signed: a scale of one, a first coefficient of 64, the end.
        mdec.write(0x2c00_0001);
        mdec.write(u32::from(1u16 << 10 | 64) | u32::from(END) << 16);
        assert_eq!(mdec.status() >> 31, 0, "something to read");
        let pixels: Vec<u8> = (0..16).flat_map(|_| mdec.read().to_le_bytes()).collect();
        // The transform takes an eighth of the first coefficient to every sample.
        assert_eq!(pixels, [8; 64]);
        assert_eq!(mdec.status() >> 31, 1);
    }

    #[test]
    fn a_colour_rounds_its_differences_and_wraps_past_nine_bits() {
        assert_eq!(rgb(0, 0, -1), [-1, 1, 0], "red's -1.4 rounds to -1, green's 183 cut to 176 rounds up");
        assert_eq!(rgb(0, 1, 0), [0, 0, 2], "green's -88 cut to -96 rounds to 0");
        assert_eq!(rgb(100, 0, 20)[0], 127);
        assert_eq!(rgb(127, 127, 0)[2], -128, "127 and 225 are 352, -160 in nine bits");
    }

    #[test]
    fn four_bits_are_the_sample_rounded() {
        let mut mdec = decoder();
        // Monochrome at four bits, unsigned: a first coefficient of 192 makes a flat block of 24.
        mdec.write(0x2000_0001);
        mdec.write(u32::from(1u16 << 10 | 192) | u32::from(END) << 16);
        let words: Vec<u32> = (0..8).map(|_| mdec.read()).collect();
        // 24 is a sixteenth and a half: it rounds to 2, 0xa unsigned, where its upper half is 9.
        assert_eq!(words, [0xaaaa_aaaa; 8]);
    }

    #[test]
    fn a_colour_macroblock_is_sixteen_by_sixteen_pixels_of_its_depth() {
        let mut mdec = decoder();
        // Fifteen bits with the mask bit, unsigned: six blocks, each its first coefficient
        // alone; no colour difference, a brightness of 64 over the middle.
        let blocks: Vec<u16> = [0, 0, 512, 512, 512, 512].iter().flat_map(|dc| [1 << 10 | (*dc & 0x3ff), END]).collect();
        mdec.write(0x3a00_0000 | blocks.len() as u32 / 2);
        for pair in blocks.chunks_exact(2) {
            mdec.write(u32::from(pair[0]) | u32::from(pair[1]) << 16);
        }
        let pixels: Vec<u16> = (0..128)
            .flat_map(|_| mdec.read().to_le_bytes())
            .collect::<Vec<u8>>()
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        // 512 as ten signed bits is -512: an eighth of it, -64, over the middle of 128.
        let grey = (128u16 - 64) >> 3;
        assert_eq!(pixels, [grey | grey << 5 | grey << 10 | 0x8000; 256]);
        // The same at twenty-four bits is three bytes a pixel.
        mdec.write(0x3000_0000 | blocks.len() as u32 / 2);
        for pair in blocks.chunks_exact(2) {
            mdec.write(u32::from(pair[0]) | u32::from(pair[1]) << 16);
        }
        assert_eq!(mdec.out.len(), 768);
        assert_eq!(mdec.read(), 0x4040_4040);
    }

    /// The block of ps1-tests' `mdec/8bit`, its brightness quantization table, and the bytes
    /// the console gives for it unsigned.
    const HEART: [u8; 128] = [
        0x1e, 0x04, 0x74, 0x00, 0xbd, 0x00, 0x93, 0x03, 0x24, 0x00, 0x2b, 0x03, 0x15, 0x00, 0xf9, 0x03, 0xe9, 0x03, 0xda, 0x03, 0xee, 0x03,
        0xfe, 0x03, 0x2b, 0x00, 0x3f, 0x00, 0xc0, 0x03, 0xfe, 0x03, 0xbe, 0x03, 0xfe, 0x03, 0xca, 0x03, 0xfd, 0x03, 0xf3, 0x03, 0xf3, 0x03,
        0xfd, 0x03, 0x07, 0x00, 0xd7, 0x03, 0x00, 0x00, 0xe0, 0x03, 0xf5, 0x03, 0x05, 0x00, 0x02, 0x00, 0xec, 0x03, 0x07, 0x00, 0x0c, 0x00,
        0x08, 0x00, 0xfe, 0x03, 0xf7, 0x03, 0xff, 0x03, 0xf9, 0x03, 0x01, 0x00, 0xdd, 0x03, 0xd8, 0x03, 0x09, 0x00, 0x16, 0x00, 0x01, 0x00,
        0x13, 0x00, 0xca, 0x03, 0x04, 0x00, 0xfa, 0x03, 0xfc, 0x03, 0xfe, 0x03, 0x00, 0x00, 0x09, 0x00, 0x0f, 0x00, 0x06, 0x00, 0xfe, 0x03,
        0xfc, 0x03, 0xf2, 0x03, 0xfa, 0x03, 0xf6, 0x03, 0x08, 0x00, 0xfa, 0x03, 0x15, 0x00, 0x01, 0x00, 0xf5, 0x03,
    ];
    const HEART_QUANTIZATION: [u8; 64] = [
        0x02, 0x10, 0x10, 0x13, 0x10, 0x13, 0x16, 0x16, 0x16, 0x16, 0x16, 0x16, 0x1a, 0x18, 0x1a, 0x1b, 0x1b, 0x1b, 0x1a, 0x1a, 0x1a, 0x1a,
        0x1b, 0x1b, 0x1b, 0x1d, 0x1d, 0x1d, 0x22, 0x22, 0x22, 0x1d, 0x1d, 0x1d, 0x1b, 0x1b, 0x1d, 0x1d, 0x20, 0x20, 0x22, 0x22, 0x25, 0x26,
        0x25, 0x23, 0x23, 0x22, 0x23, 0x26, 0x26, 0x28, 0x28, 0x28, 0x30, 0x30, 0x2e, 0x2e, 0x38, 0x38, 0x3a, 0x45, 0x45, 0x53,
    ];
    const HEART_CONSOLE: [u8; 64] = [
        0x00, 0xff, 0xff, 0x00, 0xff, 0xff, 0x04, 0x00, 0xc9, 0xec, 0xef, 0xed, 0xef, 0xfc, 0xf2, 0x00, 0xd5, 0xdb, 0xfa, 0xe8, 0xfe, 0xe8,
        0xff, 0x00, 0xb7, 0xf3, 0xec, 0xef, 0xeb, 0xff, 0xe3, 0x00, 0x00, 0xfb, 0xff, 0xf5, 0xf2, 0xff, 0x03, 0x00, 0x00, 0x05, 0xff, 0xfc,
        0xff, 0x08, 0x1a, 0x00, 0x0f, 0x28, 0x1e, 0xff, 0x05, 0x2a, 0x23, 0x00, 0x10, 0x38, 0x40, 0x29, 0x32, 0x32, 0x16, 0x0f,
    ];

    #[test]
    fn a_block_of_a_program_decodes_within_a_unit_of_the_console() {
        let mut mdec = decoder();
        mdec.write(0x4000_0000);
        for quad in HEART_QUANTIZATION.chunks_exact(4) {
            mdec.write(u32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]));
        }
        // Monochrome at eight bits, unsigned, by thirty-two words; the block ends at its last
        // coefficient, with no end word.
        mdec.write(0x2800_0020);
        for quad in HEART.chunks_exact(4) {
            mdec.write(u32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]));
        }
        let pixels: Vec<u8> = (0..16).flat_map(|_| mdec.read().to_le_bytes()).collect();
        let same = pixels.iter().zip(HEART_CONSOLE).filter(|(ours, console)| **ours == *console).count();
        let worst = pixels.iter().zip(HEART_CONSOLE).map(|(ours, console)| ours.abs_diff(console)).max();
        assert!(same >= 62, "{same} of 64 bytes are the console's: {pixels:02x?}");
        assert!(worst <= Some(1), "a byte is {worst:?} away from the console's: {pixels:02x?}");
    }

    #[test]
    fn the_status_follows_a_colour_macroblock_written_word_by_word() {
        let mut mdec = decoder();
        mdec.control(0x6000_0000);
        // Fifteen bits, unsigned: no colour difference, the first block of brightness at the
        // middle, the other three an eighth of 64 above it.
        let blocks: Vec<u16> = [0u16, 0, 0, 64, 64, 64].iter().flat_map(|dc| [1 << 10 | *dc, END]).collect();
        let words: Vec<u32> = blocks.chunks_exact(2).map(|pair| u32::from(pair[0]) | u32::from(pair[1]) << 16).collect();
        mdec.write(0x3800_0006);
        // Nothing out, busy, data wanted, fifteen bits, block 4, five words to come after one.
        assert_eq!(mdec.status(), 0xb604_0005);
        mdec.write(words[0]);
        mdec.write(words[1]);
        assert_eq!(mdec.status(), 0xb604_0003, "the colour differences put nothing out");
        mdec.write(words[2]);
        assert_eq!(mdec.status(), 0x3e01_0002, "the first block of brightness is out, the second is next");
        mdec.write(words[3]);
        mdec.write(words[4]);
        assert_eq!(mdec.status(), 0x3e03_0000);
        mdec.write(words[5]);
        assert_eq!(mdec.status(), 0x0e04_ffff, "done, the macroblock to read");
        // The port gives the blocks one after another, the DMA channel the lines of the macroblock.
        let (middle, above) = (16 * 0x421u32, 17 * 0x421u32);
        let port: Vec<u32> = (0..128).map(|_| mdec.read()).collect();
        assert_eq!(mdec.status(), 0x8604_ffff);
        assert_eq!(port[..32], [middle | middle << 16; 32]);
        assert_eq!(port[32..], [above | above << 16; 96]);
        mdec.write(0x3800_0006);
        for word in &words {
            mdec.write(*word);
        }
        let dma: Vec<u32> = (0..128).map(|_| mdec.read_dma()).collect();
        for line in dma.chunks_exact(8).take(8) {
            assert_eq!(line, [[middle | middle << 16; 4], [above | above << 16; 4]].concat());
        }
        assert_eq!(dma[64..], [above | above << 16; 64]);
    }
}
