//! The image processing unit: decodes the macroblocks of an MPEG picture from a stream of bits
//! that comes in over one DMA channel, turns them into colours, and sends them out over another.
//!
//! A command decodes from what has come in. When the bits run out in the middle of a macroblock it
//! goes back to where that one started, and starts it again once there are more.

mod codes;

use std::collections::VecDeque;

use codes::{CODES, Codes};

/// The quadwords the unit's own two queues hold.
const FIFO: usize = 8;

/// The control register's bits a program sets.
const SETTABLE: u32 = 0x47f3_0000;
const RESET: u32 = 1 << 30;
const BUSY: u32 = 1 << 31;
/// The marks of a stream that is wrong, and of a start code after a macroblock.
const WRONG: u32 = 1 << 14;
const START_CODE: u32 = 1 << 15;

/// What a macroblock's type says of it.
mod kind {
    pub(super) const INTRA: u32 = 1;
    pub(super) const FORWARD: u32 = 8;
    pub(super) const QUANT: u32 = 16;
    /// The motion is of a frame.
    pub(super) const FRAME: u32 = 128;
}

/// The bits ran out.
struct More;

/// The bits that came in and were not used up yet, from the quadword the next one is in.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    at: usize,
}

impl Bits {
    fn left(&self) -> usize {
        (8 * self.bytes.len()).saturating_sub(self.at)
    }

    /// The next `n` bits, up to 32, with zeros for those that have not come.
    fn peek(&self, n: usize) -> u32 {
        let from = self.at / 8;
        let window: [u8; 8] = std::array::from_fn(|k| self.bytes.get(from + k).copied().unwrap_or(0));
        let window = u64::from_be_bytes(window) << (self.at % 8);
        if n == 0 { 0 } else { (window >> (64 - n)) as u32 }
    }

    fn skip(&mut self, n: usize) -> Result<(), More> {
        if n > self.left() {
            return Err(More);
        }
        self.at += n;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<u32, More> {
        let out = self.peek(n);
        self.skip(n)?;
        Ok(out)
    }

    /// The next `n` bits without using them, all of them there.
    fn see(&self, n: usize) -> Result<u32, More> {
        if n > self.left() { Err(More) } else { Ok(self.peek(n)) }
    }

    /// The value of the next code of `codes` and its length; none for bits that are no code.
    fn code(&mut self, codes: &Codes) -> Result<Option<(u16, u8)>, More> {
        let (value, length) = codes.of(self.peek(codes.longest));
        if length == 0 {
            return if self.left() < codes.longest { Err(More) } else { Ok(None) };
        }
        self.skip(usize::from(length))?;
        Ok(Some((value, length)))
    }

    /// Lets the quadwords go that were used up.
    fn settle(&mut self) {
        let used = self.at / 128;
        if used > 0 {
            self.bytes.drain(..(16 * used).min(self.bytes.len()));
            self.at -= 128 * used;
        }
    }
}

/// How far the command is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Nothing to do.
    Idle,
    /// Its first bits are to be skipped, which may not have come.
    Skip(u32),
    /// Its first or next macroblock, or whatever else it reads.
    Work,
    /// Of a slice, the way to its next macroblock.
    Next,
    /// The look for a start code behind a macroblock.
    Behind,
    /// The bits that follow, for the register that shows them.
    Top,
}

/// A macroblock's samples: four blocks of brightness, two of colour.
type Samples = [i16; 384];
type Pixels = [[u8; 4]; 256];

pub(super) struct Ipu {
    control: u32,
    command: u32,
    /// What the last command that answers in the command register answered.
    data: u32,
    top: u32,
    stage: Stage,
    bits: Bits,
    /// The stream was read from since it was last cleared: part of it is in the decoder itself.
    touched: bool,
    /// The command needs more than the queue holds.
    short: bool,
    out: VecDeque<[u32; 4]>,
    /// The macroblocks a conversion has to go.
    left: u32,
    /// A macroblock is being worked at, until [`Self::resume`].
    working: bool,
    predicted: [i32; 3],
    scale: i32,
    pattern: u32,
    /// The weights of an intra block and of the others, in the order their coefficients come.
    weights: [[u8; 64]; 2],
    palette: [u16; 16],
    thresholds: [u8; 2],
    /// A command ended, which interrupts.
    pub(super) calls: bool,
    /// The macroblocks decoded.
    pub(super) blocks: u64,
}

impl Default for Ipu {
    fn default() -> Self {
        Self {
            control: 0,
            command: 0,
            data: 0,
            top: 0,
            stage: Stage::Idle,
            bits: Bits::default(),
            touched: false,
            short: false,
            out: VecDeque::new(),
            left: 0,
            working: false,
            predicted: [0; 3],
            scale: 0,
            pattern: 0,
            weights: [[0; 64]; 2],
            palette: [0; 16],
            thresholds: [0; 2],
            calls: false,
            blocks: 0,
        }
    }
}

impl Ipu {
    fn busy(&self) -> bool {
        self.stage != Stage::Idle
    }

    /// The quadwords in the decoder itself, and in the queue before it.
    fn held(&self) -> (usize, usize) {
        let all = self.bits.bytes.len() / 16;
        let inside = if self.touched { all.min(2) } else { 0 };
        (inside, (all - inside).min(FIFO))
    }

    /// A quadword can come in.
    pub(super) fn room(&self) -> bool {
        let (inside, _) = self.held();
        self.short || self.bits.bytes.len() / 16 < FIFO + inside
    }

    pub(super) fn feed(&mut self, words: [u32; 4]) {
        self.bits.bytes.extend(words.iter().flat_map(|word| word.to_le_bytes()));
        self.short = false;
    }

    pub(super) fn drain(&mut self) -> Option<[u32; 4]> {
        self.out.pop_front()
    }

    /// What it is at, for a look at what a program waits for.
    pub(super) fn report(&self) -> String {
        let (inside, queued) = self.held();
        format!(
            "ipu {:#x} {:?} control {:#x}, {} bits of {inside} and {queued} quadwords in, {} out, {} left, {} macroblocks, working {} short {}",
            self.command,
            self.stage,
            self.read(0x10),
            self.bits.left(),
            self.out.len(),
            self.left,
            self.blocks,
            self.working,
            self.short
        )
    }

    pub(super) fn read(&self, at: u32) -> u64 {
        let busy = u64::from(self.busy()) << 63;
        // A command that ran out of bits goes on from an earlier one here, but took all there were:
        // a program waits to see that before it brings more.
        let ((inside, queued), at_bit) = if self.short { ((0, 0), 0) } else { (self.held(), self.bits.at & 0x7f) };
        match at & 0xf0 {
            0x00 => {
                // Outside the two commands that answer here the register shows the next bits.
                let answers = matches!(self.command >> 28, 3 | 4);
                u64::from(if answers { self.data } else { self.bits.peek(32) }) | if answers { busy } else { 0 }
            }
            0x10 => {
                let out = self.out.len().min(FIFO) as u32;
                u64::from(self.control | queued as u32 | out << 4 | self.pattern << 8 | if self.busy() { BUSY } else { 0 })
            }
            0x20 => (at_bit | queued << 8 | inside << 16) as u64,
            0x30 => u64::from(self.top) | if matches!(self.command >> 28, 1..=4) { busy } else { 0 },
            _ => 0,
        }
    }

    pub(super) fn write(&mut self, at: u32, value: u32) {
        match at & 0xf0 {
            0x00 => self.start(value),
            0x10 => {
                let set = value & SETTABLE & !RESET;
                self.control = self.control & (WRONG | START_CODE) | set;
                if value & RESET != 0 {
                    let (weights, palette) = (self.weights, self.palette);
                    *self = Self { control: set, weights, palette, calls: true, ..Self::default() };
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, command: u32) {
        self.control &= !(WRONG | START_CODE);
        self.command = command;
        self.short = false;
        self.working = false;
        match command >> 28 {
            0 => {
                self.bits = Bits { bytes: Vec::new(), at: (command & 0x7f) as usize };
                self.touched = false;
                self.end();
            }
            9 => {
                // Of nine bits each, against samples of eight.
                self.thresholds = [command, command >> 16].map(|value| (value & 0x1ff).min(255) as u8);
                self.end();
            }
            1..=5 => {
                self.stage = Stage::Skip(command & 0x3f);
                if matches!(command >> 28, 1 | 2) {
                    self.top = 0;
                    self.scale = self.scale_of(command >> 16 & 0x1f);
                    if command >> 28 == 1 || command & 1 << 26 != 0 {
                        self.reset_prediction();
                    }
                }
            }
            6 => self.stage = Stage::Work,
            7 | 8 => {
                self.left = command & 0x7ff;
                self.stage = Stage::Work;
            }
            _ => self.end(),
        }
    }

    fn end(&mut self) {
        self.stage = Stage::Idle;
        self.calls = true;
    }

    /// The macroblock that was worked at is done.
    pub(super) fn resume(&mut self) {
        self.working = false;
    }

    /// Goes on with the command as far as its bits and the way out allow; whether a macroblock
    /// takes its time now, after which it is to be resumed.
    pub(super) fn run(&mut self) -> bool {
        while self.busy() && !self.working {
            // What a macroblock became goes out before the next is started.
            let sends = matches!(self.command >> 28, 1 | 2 | 7 | 8);
            if sends && self.out.len() > if self.stage == Stage::Work { 0 } else { FIFO } {
                break;
            }
            let from = self.bits.at;
            let before = (self.predicted, self.scale);
            self.touched = true;
            match self.step() {
                Ok(()) => self.bits.settle(),
                Err(More) => {
                    self.bits.at = from;
                    (self.predicted, self.scale) = before;
                    self.short = true;
                    return false;
                }
            }
        }
        self.busy() && self.working
    }

    fn step(&mut self) -> Result<(), More> {
        match self.stage {
            Stage::Idle => {}
            Stage::Skip(bits) => {
                self.bits.skip(bits as usize)?;
                self.stage = Stage::Work;
            }
            Stage::Work => match self.command >> 28 {
                1 => self.slice()?,
                2 => self.macroblock()?,
                3 => self.symbol()?,
                4 => {
                    self.data = self.bits.see(32)?;
                    self.top = self.data;
                    self.end();
                }
                5 => {
                    let mut weights = [0; 64];
                    for weight in &mut weights {
                        *weight = self.bits.take(8)? as u8;
                    }
                    self.weights[(self.command >> 27 & 1) as usize] = weights;
                    self.end();
                }
                6 => {
                    let mut palette = [0; 16];
                    for colour in &mut palette {
                        *colour = (self.bits.take(16)? as u16).swap_bytes();
                    }
                    self.palette = palette;
                    self.end();
                }
                7 => self.convert()?,
                _ => self.pack()?,
            },
            Stage::Next => self.next()?,
            Stage::Behind => {
                if self.bits.see(8)? == 0 {
                    // Zeros to a byte's end, and any number of bytes of them, go before a start code.
                    self.bits.skip(self.bits.at.wrapping_neg() & 7)?;
                    loop {
                        match self.bits.see(24)? {
                            0 => self.bits.skip(8)?,
                            1 => break self.control |= START_CODE,
                            _ => break self.control |= WRONG,
                        }
                    }
                }
                self.stage = Stage::Top;
            }
            Stage::Top => {
                self.top = self.bits.see(32)?;
                self.end();
            }
        }
        Ok(())
    }

    // region The parts of a stream

    fn control_bit(&self, bit: u32) -> bool {
        self.control >> bit & 1 != 0
    }

    /// A stream of the first standard.
    fn first_standard(&self) -> bool {
        self.control_bit(23)
    }

    fn precision(&self) -> u32 {
        (self.control >> 16 & 3).min(2)
    }

    fn reset_prediction(&mut self) {
        self.predicted = [128 << self.precision(); 3];
    }

    /// The step a scale's code stands for, by one of two rows.
    fn scale_of(&self, code: u32) -> i32 {
        let code = code as i32;
        if !self.control_bit(22) {
            return 2 * code;
        }
        match code {
            0..=7 => code,
            8..=15 => 2 * code - 8,
            16..=23 => 4 * code - 40,
            _ => 8 * code - 136,
        }
    }

    /// A macroblock's type of a picture of kind `picture`, and its code's length.
    fn type_of(&mut self, picture: u32) -> Result<Option<(u32, u8)>, More> {
        let codes = &CODES.types[(picture.clamp(1, 3) - 1) as usize];
        Ok(self.bits.code(codes)?.map(|(value, length)| (u32::from(value), length)))
    }

    /// One symbol of the stream, by a table the command names.
    fn symbol(&mut self) -> Result<(), More> {
        let answer = |found: Option<(u16, u8)>| found.map_or(0, |(value, length)| u32::from(value) | u32::from(length) << 16);
        self.data = match self.command >> 26 & 3 {
            0 => {
                if self.bits.see(11)? == 15 && self.first_standard() {
                    self.bits.skip(11)?;
                    0xb_0022
                } else {
                    answer(self.bits.code(&CODES.increment)?)
                }
            }
            1 => {
                let picture = self.control >> 24 & 7;
                self.type_of(picture)?.map_or(0, |(kind, length)| {
                    let motion = if picture == 3 || picture == 2 && kind & kind::FORWARD != 0 { kind::FRAME } else { 0 };
                    kind | motion | u32::from(length) << 16
                })
            }
            2 => match self.bits.code(&CODES.motion)? {
                Some((0, _)) => 0x1_0000,
                Some((size, length)) => {
                    let size = if self.bits.take(1)? == 1 { size.wrapping_neg() } else { size };
                    answer(Some((size, length + 1)))
                }
                None => 0,
            },
            _ => answer(self.bits.code(&CODES.dual)?),
        };
        if self.data == 0 {
            self.control |= WRONG;
        }
        self.stage = Stage::Top;
        Ok(())
    }

    /// The coefficients of the next block, unscrambled and weighted: `first` is an intra block's
    /// first, which was read before them.
    fn coefficients(&mut self, first: Option<i32>) -> Result<[i32; 64], More> {
        let mut block = [0; 64];
        let intra = first.is_some();
        let first_standard = self.first_standard();
        let order = &CODES.orders[usize::from(self.control_bit(20))];
        let codes = &CODES.coefficients[usize::from(intra && self.control_bit(21) && !first_standard)];
        let weights = &self.weights[usize::from(!intra)];
        let mut at = 0;
        if let Some(first) = first {
            block[0] = first;
            at = 1;
        }
        loop {
            let (run, level) = if at == 0 && self.bits.peek(1) == 1 {
                // The one code that is shorter for a block's very first coefficient.
                self.bits.skip(1)?;
                (0, 1)
            } else {
                match self.bits.code(codes)? {
                    None | Some((codes::END, _)) => break,
                    Some((codes::ESCAPE, _)) => (self.bits.take(6)? as usize, 0),
                    Some((value, _)) => (usize::from(value >> 8), i32::from(value & 0xff)),
                }
            };
            at += run;
            if at >= 64 {
                break;
            }
            let level = if level != 0 {
                if self.bits.take(1)? == 1 { -level } else { level }
            } else if first_standard {
                match i32::from(self.bits.take(8)? as u8 as i8) {
                    0 => self.bits.take(8)? as i32,
                    -128 => self.bits.take(8)? as i32 - 256,
                    level => level,
                }
            } else {
                (self.bits.take(12)? << 20) as i32 >> 20
            };
            let step = self.scale * i32::from(weights[at]);
            let size = if intra { level.abs() * step / 16 } else { (2 * level.abs() + 1) * step / 32 };
            // The first standard has every coefficient odd.
            let size = if first_standard && size & 1 == 0 && size > 0 { size - 1 } else { size };
            let value = if level < 0 { -size } else { size };
            block[usize::from(order[at])] = value.clamp(-2048, 2047);
            at += 1;
        }
        Ok(block)
    }

    /// The six blocks of a macroblock of `kind`, those `pattern` has, with the lines of its two
    /// fields apart in the stream when `fields`.
    fn samples(&mut self, intra: bool, pattern: u32, fields: bool) -> Result<Samples, More> {
        let mut out = [0; 384];
        for n in 0..6 {
            if pattern >> (5 - n) & 1 == 0 {
                continue;
            }
            let first = if intra {
                let part = n.max(3) - 3;
                let size = self.bits.code(&CODES.sizes[usize::from(part > 0)])?.map_or(0, |(size, _)| usize::from(size));
                if size > 0 {
                    let value = self.bits.take(size)? as i32;
                    self.predicted[part] += if value >> (size - 1) & 1 == 0 { value - (1 << size) + 1 } else { value };
                }
                Some(self.predicted[part] << (3 - self.precision()))
            } else {
                None
            };
            let mut block = self.coefficients(first)?;
            transform(&mut block);
            let (from, stride) = match n {
                0..=3 if fields => (n / 2 * 16 + n % 2 * 8, 32),
                0..=3 => (n / 2 * 128 + n % 2 * 8, 16),
                _ => (256 + (n - 4) * 64, 8),
            };
            for (row, samples) in block.as_chunks::<8>().0.iter().enumerate() {
                for (column, sample) in samples.iter().enumerate() {
                    let least = if intra { 0 } else { -256 };
                    out[from + row * stride + column] = (*sample).clamp(least, 255) as i16;
                }
            }
        }
        self.pattern = pattern;
        Ok(out)
    }

    /// One macroblock of samples: the command for the pictures a program puts together itself.
    fn macroblock(&mut self) -> Result<(), More> {
        let intra = self.command & 1 << 27 != 0;
        let pattern = if intra { 0x3f } else { self.bits.code(&CODES.pattern)?.map_or(0, |(pattern, _)| u32::from(pattern)) };
        let samples = self.samples(intra, pattern, self.command & 1 << 25 != 0)?;
        self.out.extend(samples.as_chunks::<8>().0.iter().map(|row| {
            let word = |n: usize| u32::from(row[2 * n] as u16) | u32::from(row[2 * n + 1] as u16) << 16;
            std::array::from_fn(word)
        }));
        self.worked(Stage::Behind);
        Ok(())
    }

    fn worked(&mut self, then: Stage) {
        self.blocks += 1;
        self.working = true;
        self.stage = then;
    }

    /// The next macroblock of a slice of an intra picture, as colours.
    fn slice(&mut self) -> Result<(), More> {
        let Some((kind, _)) = self.type_of(1)? else {
            self.stage = Stage::Behind;
            return Ok(());
        };
        let fields = self.command & 1 << 24 != 0 && self.bits.take(1)? == 1;
        if kind & kind::QUANT != 0 {
            let code = self.bits.take(5)?;
            self.scale = self.scale_of(code);
        }
        let samples = self.samples(kind & kind::INTRA != 0, 0x3f, fields)?;
        let mut pixels = self.colours(&samples.map(|sample| sample as u8));
        if self.command & 1 << 25 != 0 {
            for pixel in &mut pixels {
                pixel[..3].iter_mut().for_each(|part| *part ^= 0x80);
            }
        }
        self.send(&pixels);
        self.worked(Stage::Next);
        Ok(())
    }

    /// The step from a slice's macroblock to its next, or the slice's end.
    fn next(&mut self) -> Result<(), More> {
        let mut skipped = 0;
        loop {
            match self.bits.see(11)? {
                8 => skipped += 33,
                15 => {}
                _ => break,
            }
            self.bits.skip(11)?;
        }
        self.stage = match self.bits.code(&CODES.increment)? {
            Some((step, _)) => {
                if skipped + step > 1 {
                    self.reset_prediction();
                }
                Stage::Work
            }
            None => Stage::Behind,
        };
        Ok(())
    }

    // region Colours

    /// The colours of a macroblock, with the transparency the two thresholds give the dark ones.
    fn colours(&self, samples: &[u8; 384]) -> Pixels {
        let [least, low] = self.thresholds;
        std::array::from_fn(|n| {
            let small = n / 32 * 8 + n % 16 / 2;
            let bright = (0x95 * (i32::from(samples[n]) - 16).max(0)) >> 6;
            let [blue, red] = [256, 320].map(|from| i32::from(samples[from + small]) - 128);
            let part = |by: i32| ((bright + by + 1) >> 1).clamp(0, 255) as u8;
            let colour = [part(0xcc * red >> 6), part((-0x68 * red >> 6) + (-0x32 * blue >> 6)), part(0x102 * blue >> 6)];
            let below = |threshold: u8| colour.iter().all(|part| *part < threshold);
            match colour {
                _ if below(least) => [0; 4],
                [r, g, b] => [r, g, b, if below(low) { 0x40 } else { 0x80 }],
            }
        })
    }

    /// Sends colours out in the form the command asks for: of 32 bits, or of 16.
    fn send(&mut self, pixels: &Pixels) {
        if self.command & 1 << 27 == 0 {
            self.out.extend(pixels.as_chunks::<4>().0.iter().map(|four| four.map(u32::from_le_bytes)));
        } else {
            let small = self.small(pixels);
            self.out.extend(small.as_chunks::<8>().0.iter().map(|row| {
                let word = |n: usize| u32::from(row[2 * n]) | u32::from(row[2 * n + 1]) << 16;
                std::array::from_fn(word)
            }));
        }
    }

    /// Colours of 16 bits, with a pattern over them that hides the steps if the command asks.
    fn small(&self, pixels: &Pixels) -> [u16; 256] {
        const PATTERN: [[i16; 4]; 4] = [[-4, 0, -3, 1], [2, -2, 3, -1], [-3, 1, -4, 0], [3, -1, 2, -2]];
        let hides = self.command & 1 << 26 != 0;
        std::array::from_fn(|n| {
            let by = if hides { PATTERN[n / 16 & 3][n & 3] } else { 0 };
            let part = |k: usize| ((i16::from(pixels[n][k]) + by).clamp(0, 255) >> 3) as u16;
            part(0) | part(1) << 5 | part(2) << 10 | u16::from(pixels[n][3] == 0x40) << 15
        })
    }

    /// Samples to colours, a macroblock at a time.
    fn convert(&mut self) -> Result<(), More> {
        if self.left == 0 {
            self.end();
            return Ok(());
        }
        let mut samples = [0; 384];
        for sample in &mut samples {
            *sample = self.bits.take(8)? as u8;
        }
        let pixels = self.colours(&samples);
        self.send(&pixels);
        self.left -= 1;
        Ok(())
    }

    /// Colours of 32 bits to smaller ones, or to the palette's nearest.
    fn pack(&mut self) -> Result<(), More> {
        if self.left == 0 {
            self.end();
            return Ok(());
        }
        let mut pixels = [[0; 4]; 256];
        for part in pixels.as_flattened_mut() {
            *part = self.bits.take(8)? as u8;
        }
        if self.command & 1 << 27 != 0 {
            self.send(&pixels);
        } else {
            let small = self.small(&pixels);
            let parts = |colour: u16| [0, 5, 10].map(|shift| i32::from(colour >> shift & 31));
            let nearest = |colour: u16| {
                let far = |n: &usize| parts(colour).iter().zip(parts(self.palette[*n])).map(|(a, b)| (a - b) * (a - b)).sum::<i32>();
                (0..16).min_by_key(far).unwrap_or(0) as u32
            };
            let rows = small.as_chunks::<32>().0.iter();
            let words = rows.map(|row| std::array::from_fn(|w| (0..8).fold(0, |word, n| word | nearest(row[8 * w + n]) << (4 * n))));
            self.out.extend(words);
        }
        self.left -= 1;
        Ok(())
    }
}

/// The inverse cosine transform of a block, in whole numbers: Wang's, as the standard's own
/// decoder has it.
fn transform(block: &mut [i32; 64]) {
    const W: [i32; 8] = [0, 2841, 2676, 2408, 0, 1609, 1108, 565];
    let pass = |x: [i32; 8], round: i32, small: u32| {
        let [a, b, c, d, e, f, g, h] = x;
        let half = if small == 0 { 0 } else { 1 << (small - 1) };
        let turn = |low: usize, high: usize, p: i32, q: i32| {
            // p by the high weight and q by the low one, and the other way round.
            ((W[high] * p + W[low] * q + half) >> small, (W[low] * p - W[high] * q + half) >> small)
        };
        let (b1, h1) = turn(7, 1, b, h);
        let (f1, d1) = turn(3, 5, f, d);
        let (c1, g1) = turn(6, 2, c, g);
        let (sum, difference) = (a + e + round, a - e + round);
        let (outer, inner) = (b1 + f1, h1 + d1);
        let (p, q) = (b1 - f1, h1 - d1);
        let (p, q) = ((181 * (p + q) + 128) >> 8, (181 * (p - q) + 128) >> 8);
        let even = [sum + c1, difference + g1, difference - g1, sum - c1];
        let odd = [outer, p, q, inner];
        std::array::from_fn::<i32, 8, _>(|n| if n < 4 { even[n] + odd[n] } else { even[7 - n] - odd[7 - n] })
    };
    for row in block.as_chunks_mut::<8>().0 {
        let mut x = *row;
        (x[0], x[4]) = (x[0] << 11, x[4] << 11);
        *row = pass(x, 128, 0).map(|value| value >> 8);
    }
    for n in 0..8 {
        let mut x: [i32; 8] = std::array::from_fn(|k| block[8 * k + n]);
        (x[0], x[4]) = (x[0] << 8, x[4] << 8);
        for (k, value) in pass(x, 8192, 3).into_iter().enumerate() {
            block[8 * k + n] = value >> 14;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit with `bits`, written as ones and zeros, and zeros behind them.
    fn with(bits: &str, control: u32, command: u32) -> Ipu {
        let bits: Vec<u8> = bits.bytes().filter(|b| *b != b' ').map(|b| b - b'0').collect();
        let mut bytes: Vec<u8> = bits.chunks(8).map(|byte| byte.iter().enumerate().fold(0, |all, (n, bit)| all | bit << (7 - n))).collect();
        bytes.resize(bytes.len().next_multiple_of(16) + 16, 0);
        let mut ipu = Ipu::default();
        ipu.write(0x10, control);
        ipu.write(0, 0);
        ipu.weights = [[16; 64]; 2];
        for quadword in bytes.as_chunks::<16>().0 {
            ipu.feed(std::array::from_fn(|n| u32::from_le_bytes(std::array::from_fn(|k| quadword[4 * n + k]))));
        }
        ipu.write(0, command);
        while ipu.run() {
            ipu.resume();
        }
        ipu
    }

    /// The transform against its definition.
    #[test]
    fn the_transform_is_the_cosine_one() {
        let mut block = [0; 64];
        for (at, value) in [(0, 700), (1, -120), (8, 95), (10, 60), (27, -45), (63, 33)] {
            block[at] = value;
        }
        let from = block;
        transform(&mut block);
        for (n, got) in block.iter().enumerate() {
            let (y, x) = ((n / 8) as f64, (n % 8) as f64);
            let side = |k: usize, at: f64| {
                let weight = if k == 0 { 0.5f64.sqrt() } else { 1.0 };
                weight * ((2.0 * at + 1.0) * k as f64 * std::f64::consts::PI / 16.0).cos()
            };
            let want: f64 = (0..64).map(|k| f64::from(from[k]) * side(k / 8, y) * side(k % 8, x) / 4.0).sum();
            assert!((want - f64::from(*got)).abs() <= 1.0, "{n}: {want} and {got}");
        }
    }

    /// A flat intra macroblock: each block's first coefficient as predicted, and nothing after it.
    #[test]
    fn a_flat_macroblock_is_grey() {
        let block = "100 10";
        let colour = "00 10";
        let ipu = with(&format!("{}{}", block.repeat(4), colour.repeat(2)), 0, 0x2c00_0000 | 1 << 16);
        assert_eq!(ipu.out.len(), 48);
        assert!(ipu.out.iter().all(|row| *row == [0x0080_0080; 4]), "{:x?}", ipu.out);
    }

    #[test]
    fn a_command_waits_for_bits_that_have_not_come() {
        let mut ipu = Ipu::default();
        ipu.write(0, 0);
        ipu.calls = false;
        ipu.write(0, 0x4000_0008);
        assert!(!ipu.run());
        assert!(ipu.read(0x10) >> 31 & 1 == 1 && !ipu.calls);
        ipu.feed([0x4433_2211, 0x55, 0, 0]);
        ipu.run();
        assert_eq!((ipu.read(0) as u32, ipu.read(0x20) & 0x7f), (0x2233_4455, 8));
        assert!(ipu.calls);
    }

    /// A block whose coefficients stop in the middle: the unit has taken all it was given.
    #[test]
    fn a_command_out_of_bits_has_taken_them_all() {
        let mut ipu = Ipu::default();
        ipu.write(0, 0);
        ipu.weights = [[16; 64]; 2];
        // The first coefficient, then ones of one until the quadword is full.
        let bit = |n: usize| if n < 3 { n == 0 } else { n % 3 != 2 };
        let bytes: [u8; 16] = std::array::from_fn(|k| (0..8).fold(0, |all, n| all << 1 | u8::from(bit(8 * k + n))));
        ipu.feed(std::array::from_fn(|n| u32::from_le_bytes(std::array::from_fn(|k| bytes[4 * n + k]))));
        ipu.write(0, 0x2c00_0000 | 1 << 16);
        while ipu.run() {
            ipu.resume();
        }
        assert!(ipu.short, "the command had bits enough");
        assert_eq!((ipu.read(0x20), ipu.read(0x10) & 0xf, ipu.read(0x10) >> 31 & 1), (0, 0, 1));
    }

    #[test]
    fn symbols_answer_with_their_length() {
        // An increment of two, a motion of minus three, a type of a picture between others.
        assert_eq!(with("011 1", 0, 0x3000_0000).data, 0x3_0002);
        assert_eq!(with("0001 1", 0, 0x3800_0000).data, 0x5_fffd);
        assert_eq!(with("0011", 3 << 24, 0x3400_0000).data, 0x4_008a);
    }
}
