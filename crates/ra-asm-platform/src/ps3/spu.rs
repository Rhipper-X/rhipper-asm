//! One of the console's other processors: a hundred and twenty-eight registers of a hundred and
//! twenty-eight bits, and a memory of its own that nothing else addresses. It runs until its
//! budget is spent or it meets what only the kernel can answer: a stop with a code, or a channel.
//!
//! A register is kept as one number whose top word is the first of its four, the one a scalar
//! lives in.

/// The size of the processor's memory.
pub const STORE: usize = 0x4_0000;
/// What an address keeps of a number.
const WITHIN: u32 = STORE as u32 - 1;

/// Why a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Budget,
    /// A stop with its code. The instruction is the one at hand.
    Signal(u32),
    /// A channel read, counted or written, which is the instruction at hand.
    Channel,
    /// A halt a comparison asked for.
    Halt,
    Unknown(u32),
}

pub struct Spu {
    pub r: [u128; 128],
    pub pc: u32,
    pub store: Box<[u8]>,
    /// The instructions run.
    pub steps: u64,
    status: u128,
    /// Where an interrupt returns to.
    pub saved: u32,
}

impl std::fmt::Debug for Spu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Spu at {:#x}", self.pc)
    }
}

impl Default for Spu {
    fn default() -> Self {
        Self::new()
    }
}

fn words(value: u128) -> [u32; 4] {
    [(value >> 96) as u32, (value >> 64) as u32, (value >> 32) as u32, value as u32]
}

fn of_words(w: [u32; 4]) -> u128 {
    u128::from(w[0]) << 96 | u128::from(w[1]) << 64 | u128::from(w[2]) << 32 | u128::from(w[3])
}

fn halves(value: u128) -> [u16; 8] {
    std::array::from_fn(|n| (value >> (112 - 16 * n)) as u16)
}

fn of_halves(h: [u16; 8]) -> u128 {
    h.iter().fold(0, |all, half| all << 16 | u128::from(*half))
}

fn doubles(value: u128) -> [u64; 2] {
    [(value >> 64) as u64, value as u64]
}

fn of_doubles(d: [u64; 2]) -> u128 {
    u128::from(d[0]) << 64 | u128::from(d[1])
}

/// A register whose first word is a value, and the rest nothing.
pub fn scalar(value: u32) -> u128 {
    u128::from(value) << 96
}

/// A register's first word.
pub fn first(value: u128) -> u32 {
    (value >> 96) as u32
}

fn each_word(a: u128, b: u128, f: impl Fn(u32, u32) -> u32) -> u128 {
    let (a, b) = (words(a), words(b));
    of_words(std::array::from_fn(|n| f(a[n], b[n])))
}

fn each_half(a: u128, b: u128, f: impl Fn(u16, u16) -> u16) -> u128 {
    let (a, b) = (halves(a), halves(b));
    of_halves(std::array::from_fn(|n| f(a[n], b[n])))
}

fn each_byte(a: u128, b: u128, f: impl Fn(u8, u8) -> u8) -> u128 {
    let (a, b) = (a.to_be_bytes(), b.to_be_bytes());
    u128::from_be_bytes(std::array::from_fn(|n| f(a[n], b[n])))
}

fn each_float(a: u128, b: u128, f: impl Fn(f32, f32) -> f32) -> u128 {
    each_word(a, b, |a, b| f(f32::from_bits(a), f32::from_bits(b)).to_bits())
}

fn each_double(a: u128, b: u128, f: impl Fn(f64, f64) -> f64) -> u128 {
    let (a, b) = (doubles(a), doubles(b));
    of_doubles(std::array::from_fn(|n| f(f64::from_bits(a[n]), f64::from_bits(b[n])).to_bits()))
}

fn mask32(yes: bool) -> u32 {
    if yes { u32::MAX } else { 0 }
}

fn mask16(yes: bool) -> u16 {
    if yes { u16::MAX } else { 0 }
}

fn mask8(yes: bool) -> u8 {
    if yes { u8::MAX } else { 0 }
}

fn low(word: u32) -> i32 {
    i32::from(word as i16)
}

fn high(word: u32) -> i32 {
    i32::from((word >> 16) as i16)
}

/// The places a value of `size` bytes goes to in a register, for the address given: every byte
/// names the second register's, but the ones the value replaces.
fn insertion(at: u32, size: u32) -> u128 {
    let at = (at & 0xf & !(size - 1)) as usize;
    let mut bytes: [u8; 16] = std::array::from_fn(|n| 0x10 + n as u8);
    for n in 0..size as usize {
        bytes[at + n] = (8 - size as usize + n) as u8 & if size == 8 { 7 } else { 3 } | if size == 1 { 3 } else { 0 };
    }
    if size == 2 {
        bytes[at] = 2;
        bytes[at + 1] = 3;
    }
    u128::from_be_bytes(bytes)
}

impl Spu {
    pub fn new() -> Self {
        Self { r: [0; 128], pc: 0, store: vec![0; STORE].into_boxed_slice(), steps: 0, status: 0, saved: 0 }
    }

    pub fn word(&self, at: u32) -> u32 {
        let at = (at & WITHIN & !3) as usize;
        u32::from_be_bytes([self.store[at], self.store[at + 1], self.store[at + 2], self.store[at + 3]])
    }

    fn load(&self, at: u32) -> u128 {
        let at = (at & WITHIN & !0xf) as usize;
        u128::from_be_bytes(self.store[at..at + 16].try_into().unwrap_or([0; 16]))
    }

    fn keep(&mut self, at: u32, value: u128) {
        let at = (at & WITHIN & !0xf) as usize;
        self.store[at..at + 16].copy_from_slice(&value.to_be_bytes());
    }

    /// Runs at most `budget` instructions.
    pub fn run(&mut self, budget: u64) -> Stop {
        for _ in 0..budget {
            if let Some(stop) = self.step() {
                return stop;
            }
            self.steps += 1;
        }
        Stop::Budget
    }

    #[allow(clippy::too_many_lines, clippy::cognitive_complexity)]
    fn step(&mut self) -> Option<Stop> {
        let pc = self.pc & WITHIN & !3;
        let word = self.word(pc);
        let (t, a, b) = ((word & 0x7f) as usize, (word >> 7 & 0x7f) as usize, (word >> 14 & 0x7f) as usize);
        let (ra, rb, rt) = (self.r[a], self.r[b], self.r[t]);
        let mut next = pc + 4;
        // The forms of an immediate: seven, ten, sixteen bits, each with its sign.
        let i7 = ((word >> 14 & 0x7f) as i32) << 25 >> 25;
        let i10 = ((word >> 14 & 0x3ff) as i32) << 22 >> 22;
        let i16 = ((word >> 7 & 0xffff) as i32) << 16 >> 16;
        let (w10, h10, b10) = (i10 as u32, i10 as u16, i10 as u8);
        let away = pc.wrapping_add((i16 << 2) as u32) & WITHIN;
        let absolute = (i16 << 2) as u32 & WITHIN;
        let by_word = |f: &dyn Fn(u32) -> u32| of_words(words(ra).map(f));
        let by_half = |f: &dyn Fn(u16) -> u16| of_halves(halves(ra).map(f));
        let by_byte = |f: &dyn Fn(u8) -> u8| u128::from_be_bytes(ra.to_be_bytes().map(f));
        let count = first(rb);
        let value = if word >> 31 == 1 {
            // Three registers in and one out, which is where the third would be.
            let (c, out) = (self.r[t], (word >> 21 & 0x7f) as usize);
            let value = match word >> 28 {
                0x8 => c & rb | !c & ra,
                0xb => {
                    let (from_a, from_b) = (ra.to_be_bytes(), rb.to_be_bytes());
                    u128::from_be_bytes(c.to_be_bytes().map(|x| match x {
                        x if x & 0xc0 == 0x80 => 0,
                        x if x & 0xe0 == 0xc0 => 0xff,
                        x if x & 0xe0 == 0xe0 => 0x80,
                        x if x & 0x10 == 0 => from_a[(x & 0xf) as usize],
                        x => from_b[(x & 0xf) as usize],
                    }))
                }
                0xc => each_word(each_word(ra, rb, |a, b| (low(a) * low(b)) as u32), c, u32::wrapping_add),
                0xd => each_float(each_float(ra, rb, |a, b| a * b), c, |product, c| c - product),
                0xe => each_float(each_float(ra, rb, |a, b| a * b), c, |product, c| product + c),
                0xf => each_float(each_float(ra, rb, |a, b| a * b), c, |product, c| product - c),
                _ => return Some(Stop::Unknown(word)),
            };
            self.r[out] = value;
            self.pc = next;
            return None;
        } else {
            match (word >> 25, word >> 24, word >> 23, word >> 22, word >> 21) {
                (0x21, ..) => Some(of_words([word >> 7 & 0x3_ffff; 4])),
                (0x08 | 0x09, ..) => None,
                // --- an immediate of ten bits ---
                (_, 0x34, ..) => Some(self.load(first(ra).wrapping_add((i10 << 4) as u32))),
                (_, 0x24, ..) => {
                    self.keep(first(ra).wrapping_add((i10 << 4) as u32), rt);
                    None
                }
                (_, 0x1d, ..) => Some(by_half(&|a| a.wrapping_add(h10))),
                (_, 0x1c, ..) => Some(by_word(&|a| a.wrapping_add(w10))),
                (_, 0x0d, ..) => Some(by_half(&|a| h10.wrapping_sub(a))),
                (_, 0x0c, ..) => Some(by_word(&|a| w10.wrapping_sub(a))),
                (_, 0x74, ..) => Some(by_word(&|a| (low(a) * i10) as u32)),
                (_, 0x75, ..) => Some(by_word(&|a| (a & 0xffff).wrapping_mul(w10 & 0xffff))),
                (_, 0x16, ..) => Some(by_byte(&|a| a & b10)),
                (_, 0x15, ..) => Some(by_half(&|a| a & h10)),
                (_, 0x14, ..) => Some(by_word(&|a| a & w10)),
                (_, 0x06, ..) => Some(by_byte(&|a| a | b10)),
                (_, 0x05, ..) => Some(by_half(&|a| a | h10)),
                (_, 0x04, ..) => Some(by_word(&|a| a | w10)),
                (_, 0x46, ..) => Some(by_byte(&|a| a ^ b10)),
                (_, 0x45, ..) => Some(by_half(&|a| a ^ h10)),
                (_, 0x44, ..) => Some(by_word(&|a| a ^ w10)),
                (_, 0x7f, ..) if first(ra) == w10 => return Some(Stop::Halt),
                (_, 0x4f, ..) if first(ra) as i32 > i10 => return Some(Stop::Halt),
                (_, 0x5f, ..) if first(ra) > w10 => return Some(Stop::Halt),
                (_, 0x7f | 0x4f | 0x5f, ..) => None,
                (_, 0x7e, ..) => Some(by_byte(&|a| mask8(a == b10))),
                (_, 0x7d, ..) => Some(by_half(&|a| mask16(a == h10))),
                (_, 0x7c, ..) => Some(by_word(&|a| mask32(a == w10))),
                (_, 0x4e, ..) => Some(by_byte(&|a| mask8(a as i8 > b10 as i8))),
                (_, 0x4d, ..) => Some(by_half(&|a| mask16(a as i16 > h10 as i16))),
                (_, 0x4c, ..) => Some(by_word(&|a| mask32(a as i32 > i10))),
                (_, 0x5e, ..) => Some(by_byte(&|a| mask8(a > b10))),
                (_, 0x5d, ..) => Some(by_half(&|a| mask16(a > h10))),
                (_, 0x5c, ..) => Some(by_word(&|a| mask32(a > w10))),
                // --- an immediate of sixteen bits ---
                (_, _, 0x083, ..) => Some(of_halves([i16 as u16; 8])),
                (_, _, 0x082, ..) => Some(of_words([(i16 as u32) << 16; 4])),
                (_, _, 0x081, ..) => Some(of_words([i16 as u32; 4])),
                (_, _, 0x0c1, ..) => Some(of_words(words(rt).map(|t| t | i16 as u32 & 0xffff))),
                (_, _, 0x065, ..) => Some(u128::from_be_bytes(std::array::from_fn(|n| mask8(i16 as u32 >> (15 - n) & 1 != 0)))),
                (_, _, 0x061, ..) => Some(self.load(absolute)),
                (_, _, 0x067, ..) => Some(self.load(away)),
                (_, _, 0x041, ..) => {
                    self.keep(absolute, rt);
                    None
                }
                (_, _, 0x047, ..) => {
                    self.keep(away, rt);
                    None
                }
                (_, _, 0x064, ..) => {
                    next = away;
                    None
                }
                (_, _, 0x060, ..) => {
                    next = absolute;
                    None
                }
                (_, _, 0x066 | 0x062, ..) => {
                    next = if word >> 23 == 0x066 { away } else { absolute };
                    Some(scalar(pc + 4))
                }
                (_, _, 0x042 | 0x040 | 0x046 | 0x044, ..) => {
                    let tested = if word >> 23 & 4 == 0 { first(rt) } else { first(rt) & 0xffff };
                    if (tested != 0) == (word >> 23 & 2 != 0) {
                        next = away;
                    }
                    None
                }
                // --- floats to and from integers, scaled ---
                (_, _, _, 0x1da | 0x1db, _) => {
                    let scale = 2f32.powi(155 - (word >> 14 & 0xff) as i32);
                    let signed = word >> 22 == 0x1da;
                    Some(by_word(&|a| ((if signed { a as i32 as f32 } else { a as f32 }) / scale).to_bits()))
                }
                (_, _, _, 0x1d8, _) => {
                    let scale = 2f32.powi(173 - (word >> 14 & 0xff) as i32);
                    Some(by_word(&|a| {
                        (f64::from(f32::from_bits(a)) * f64::from(scale)).clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32 as u32
                    }))
                }
                (_, _, _, 0x1d9, _) => {
                    let scale = 2f32.powi(173 - (word >> 14 & 0xff) as i32);
                    Some(by_word(&|a| (f64::from(f32::from_bits(a)) * f64::from(scale)).clamp(0.0, f64::from(u32::MAX)) as u32))
                }
                (.., op) => match op {
                    0x000 => return Some(Stop::Signal(word & 0x3fff)),
                    0x140 => return Some(Stop::Signal(0x3fff)),
                    0x00d | 0x00f | 0x10d => return Some(Stop::Channel),
                    0x001 | 0x201 | 0x002 | 0x003 | 0x10c | 0x1ac => None,
                    0x00c => Some(0),
                    // --- memory ---
                    0x1c4 => Some(self.load(first(ra).wrapping_add(count))),
                    0x144 => {
                        self.keep(first(ra).wrapping_add(count), rt);
                        None
                    }
                    0x1f4..=0x1f7 => Some(insertion(first(ra).wrapping_add(i7 as u32), 1 << (op - 0x1f4))),
                    0x1d4..=0x1d7 => Some(insertion(first(ra).wrapping_add(count), 1 << (op - 0x1d4))),
                    // --- sums and products ---
                    0x0c8 => Some(each_half(ra, rb, u16::wrapping_add)),
                    0x0c0 => Some(each_word(ra, rb, u32::wrapping_add)),
                    0x048 => Some(each_half(ra, rb, |a, b| b.wrapping_sub(a))),
                    0x040 => Some(each_word(ra, rb, |a, b| b.wrapping_sub(a))),
                    0x340 => Some(each_word(each_word(ra, rb, u32::wrapping_add), rt, |sum, t| sum.wrapping_add(t & 1))),
                    0x0c2 => Some(each_word(ra, rb, |a, b| u32::from(a.checked_add(b).is_none()))),
                    0x342 => {
                        let (a, b, t) = (words(ra), words(rb), words(rt));
                        Some(of_words(std::array::from_fn(|n| ((u64::from(a[n]) + u64::from(b[n]) + u64::from(t[n] & 1)) >> 32) as u32)))
                    }
                    0x341 => Some(each_word(each_word(ra, rb, |a, b| b.wrapping_add(!a)), rt, |sum, t| sum.wrapping_add(t & 1))),
                    0x042 => Some(each_word(ra, rb, |a, b| u32::from(a <= b))),
                    0x343 => {
                        let (a, b, t) = (words(ra), words(rb), words(rt));
                        Some(of_words(std::array::from_fn(|n| ((u64::from(b[n]) + u64::from(!a[n]) + u64::from(t[n] & 1)) >> 32) as u32)))
                    }
                    0x3c4 => Some(each_word(ra, rb, |a, b| (low(a) * low(b)) as u32)),
                    0x3cc => Some(each_word(ra, rb, |a, b| (a & 0xffff) * (b & 0xffff))),
                    0x3c5 => Some(each_word(ra, rb, |a, b| (a >> 16).wrapping_mul(b & 0xffff) << 16)),
                    0x3c7 => Some(each_word(ra, rb, |a, b| ((low(a) * low(b)) >> 16) as u32)),
                    0x3c6 => Some(each_word(ra, rb, |a, b| (high(a) * high(b)) as u32)),
                    0x346 => Some(each_word(each_word(ra, rb, |a, b| (high(a) * high(b)) as u32), rt, u32::wrapping_add)),
                    0x3ce => Some(each_word(ra, rb, |a, b| (a >> 16) * (b >> 16))),
                    0x34e => Some(each_word(each_word(ra, rb, |a, b| (a >> 16) * (b >> 16)), rt, u32::wrapping_add)),
                    0x2a5 => Some(by_word(&u32::leading_zeros)),
                    0x2b4 => Some(by_byte(&|a| a.count_ones() as u8)),
                    0x1b6 => Some(u128::from_be_bytes(std::array::from_fn(|n| mask8(first(ra) >> (15 - n) & 1 != 0)))),
                    0x1b5 => Some(of_halves(std::array::from_fn(|n| mask16(first(ra) >> (7 - n) & 1 != 0)))),
                    0x1b4 => Some(of_words(std::array::from_fn(|n| mask32(first(ra) >> (3 - n) & 1 != 0)))),
                    0x1b2 => Some(scalar(ra.to_be_bytes().iter().fold(0, |all, byte| all << 1 | u32::from(byte & 1)))),
                    0x1b1 => Some(scalar(halves(ra).iter().fold(0, |all, half| all << 1 | u32::from(half & 1)))),
                    0x1b0 => Some(scalar(words(ra).iter().fold(0, |all, word| all << 1 | word & 1))),
                    0x0d3 => Some(each_byte(ra, rb, |a, b| ((u16::from(a) + u16::from(b) + 1) >> 1) as u8)),
                    0x053 => Some(each_byte(ra, rb, u8::abs_diff)),
                    0x253 => {
                        let sum = |word: u32| word.to_be_bytes().iter().map(|byte| u32::from(*byte)).sum::<u32>();
                        Some(each_word(ra, rb, |a, b| sum(b) << 16 | sum(a)))
                    }
                    0x2b6 => Some(by_half(&|a| a as i8 as u16)),
                    0x2ae => Some(by_word(&|a| a as i16 as u32)),
                    0x2a6 => Some(of_doubles(doubles(ra).map(|a| a as i32 as u64))),
                    // --- bits ---
                    0x0c1 => Some(ra & rb),
                    0x2c1 => Some(ra & !rb),
                    0x041 => Some(ra | rb),
                    0x2c9 => Some(ra | !rb),
                    0x1f0 => Some(scalar(words(ra).iter().fold(0, |all, word| all | word))),
                    0x241 => Some(ra ^ rb),
                    0x0c9 => Some(!(ra & rb)),
                    0x049 => Some(!(ra | rb)),
                    0x249 => Some(!(ra ^ rb)),
                    // --- shifts to the left, and turns ---
                    0x05f => Some(each_half(ra, rb, |a, b| a.checked_shl(u32::from(b & 0x1f)).unwrap_or(0))),
                    0x07f => Some(by_half(&|a| a.checked_shl(i7 as u32 & 0x1f).unwrap_or(0))),
                    0x05b => Some(each_word(ra, rb, |a, b| a.checked_shl(b & 0x3f).unwrap_or(0))),
                    0x07b => Some(by_word(&|a| a.checked_shl(i7 as u32 & 0x3f).unwrap_or(0))),
                    0x1db => Some(ra << (count & 7)),
                    0x1fb => Some(ra << (i7 & 7)),
                    0x1df => Some(ra.checked_shl((count & 0x1f) * 8).unwrap_or(0)),
                    0x1ff => Some(ra.checked_shl((i7 as u32 & 0x1f) * 8).unwrap_or(0)),
                    0x1cf => Some(ra.checked_shl((count >> 3 & 0x1f) * 8).unwrap_or(0)),
                    0x05c => Some(each_half(ra, rb, |a, b| a.rotate_left(u32::from(b & 0xf)))),
                    0x07c => Some(by_half(&|a| a.rotate_left(i7 as u32 & 0xf))),
                    0x058 => Some(each_word(ra, rb, |a, b| a.rotate_left(b & 0x1f))),
                    0x078 => Some(by_word(&|a| a.rotate_left(i7 as u32 & 0x1f))),
                    0x1dc => Some(ra.rotate_left((count & 0xf) * 8)),
                    0x1fc => Some(ra.rotate_left((i7 as u32 & 0xf) * 8)),
                    0x1cc => Some(ra.rotate_left((count >> 3 & 0xf) * 8)),
                    0x1d8 => Some(ra.rotate_left(count & 7)),
                    0x1f8 => Some(ra.rotate_left(i7 as u32 & 7)),
                    // --- shifts to the right, by the count taken from nothing ---
                    0x05d => Some(each_half(ra, rb, |a, b| a.checked_shr(u32::from(b.wrapping_neg() & 0x1f)).unwrap_or(0))),
                    0x07d => Some(by_half(&|a| a.checked_shr(i7.wrapping_neg() as u32 & 0x1f).unwrap_or(0))),
                    0x059 => Some(each_word(ra, rb, |a, b| a.checked_shr(b.wrapping_neg() & 0x3f).unwrap_or(0))),
                    0x079 => Some(by_word(&|a| a.checked_shr(i7.wrapping_neg() as u32 & 0x3f).unwrap_or(0))),
                    0x1dd => Some(ra.checked_shr((count.wrapping_neg() & 0x1f) * 8).unwrap_or(0)),
                    0x1fd => Some(ra.checked_shr((i7.wrapping_neg() as u32 & 0x1f) * 8).unwrap_or(0)),
                    0x1cd => Some(ra.checked_shr(((count >> 3).wrapping_neg() & 0x1f) * 8).unwrap_or(0)),
                    0x1d9 => Some(ra >> (count.wrapping_neg() & 7)),
                    0x1f9 => Some(ra >> (i7.wrapping_neg() as u32 & 7)),
                    0x05e => Some(each_half(ra, rb, |a, b| (a as i16 >> (b.wrapping_neg() & 0x1f).min(15)) as u16)),
                    0x07e => Some(by_half(&|a| (a as i16 >> (i7.wrapping_neg() as u32 & 0x1f).min(15)) as u16)),
                    0x05a => Some(each_word(ra, rb, |a, b| (a as i32 >> (b.wrapping_neg() & 0x3f).min(31)) as u32)),
                    0x07a => Some(by_word(&|a| (a as i32 >> (i7.wrapping_neg() as u32 & 0x3f).min(31)) as u32)),
                    // --- comparisons ---
                    0x3d8 if first(ra) == first(rb) => return Some(Stop::Halt),
                    0x258 if first(ra) as i32 > first(rb) as i32 => return Some(Stop::Halt),
                    0x2d8 if first(ra) > first(rb) => return Some(Stop::Halt),
                    0x3d8 | 0x258 | 0x2d8 => None,
                    0x3d0 => Some(each_byte(ra, rb, |a, b| mask8(a == b))),
                    0x3c8 => Some(each_half(ra, rb, |a, b| mask16(a == b))),
                    0x3c0 => Some(each_word(ra, rb, |a, b| mask32(a == b))),
                    0x250 => Some(each_byte(ra, rb, |a, b| mask8(a as i8 > b as i8))),
                    0x248 => Some(each_half(ra, rb, |a, b| mask16(a as i16 > b as i16))),
                    0x240 => Some(each_word(ra, rb, |a, b| mask32(a as i32 > b as i32))),
                    0x2d0 => Some(each_byte(ra, rb, |a, b| mask8(a > b))),
                    0x2c8 => Some(each_half(ra, rb, |a, b| mask16(a > b))),
                    0x2c0 => Some(each_word(ra, rb, |a, b| mask32(a > b))),
                    // --- branches through a register ---
                    0x1a8 => {
                        next = first(ra) & WITHIN & !3;
                        None
                    }
                    0x1a9 => {
                        next = first(ra) & WITHIN & !3;
                        Some(scalar(pc + 4))
                    }
                    0x1aa => {
                        next = self.saved;
                        None
                    }
                    // No event is ever pending here when this asks.
                    0x1ab => Some(scalar(pc + 4)),
                    0x128..=0x12b => {
                        let tested = if op & 2 == 0 { first(rt) } else { first(rt) & 0xffff };
                        if (tested != 0) == (op & 1 != 0) {
                            next = first(ra) & WITHIN & !3;
                        }
                        None
                    }
                    // --- floats ---
                    0x2c4 => Some(each_float(ra, rb, |a, b| a + b)),
                    0x2c5 => Some(each_float(ra, rb, |a, b| a - b)),
                    0x2c6 => Some(each_float(ra, rb, |a, b| a * b)),
                    0x2cc => Some(each_double(ra, rb, |a, b| a + b)),
                    0x2cd => Some(each_double(ra, rb, |a, b| a - b)),
                    0x2ce => Some(each_double(ra, rb, |a, b| a * b)),
                    0x35c => Some(each_double(each_double(ra, rb, |a, b| a * b), rt, |product, t| product + t)),
                    0x35d => Some(each_double(each_double(ra, rb, |a, b| a * b), rt, |product, t| product - t)),
                    0x35e => Some(each_double(each_double(ra, rb, |a, b| a * b), rt, |product, t| t - product)),
                    0x35f => Some(each_double(each_double(ra, rb, |a, b| a * b), rt, |product, t| -(product + t))),
                    // The estimate is the value itself, and the step that betters it keeps it.
                    0x1b8 => Some(by_word(&|a| (1.0 / f32::from_bits(a)).to_bits())),
                    0x1b9 => Some(by_word(&|a| (1.0 / f32::from_bits(a).abs().sqrt()).to_bits())),
                    0x3d4 => Some(rb),
                    0x3b9 => Some(of_doubles(doubles(ra).map(|a| u64::from((f64::from_bits(a) as f32).to_bits()) << 32))),
                    0x3b8 => Some(of_doubles(doubles(ra).map(|a| f64::from(f32::from_bits((a >> 32) as u32)).to_bits()))),
                    0x3c2 => Some(each_word(ra, rb, |a, b| mask32(f32::from_bits(a) == f32::from_bits(b)))),
                    0x3ca => Some(each_word(ra, rb, |a, b| mask32(f32::from_bits(a).abs() == f32::from_bits(b).abs()))),
                    0x2c2 => Some(each_word(ra, rb, |a, b| mask32(f32::from_bits(a) > f32::from_bits(b)))),
                    0x2ca => Some(each_word(ra, rb, |a, b| mask32(f32::from_bits(a).abs() > f32::from_bits(b).abs()))),
                    0x3c3 | 0x3cb | 0x2c3 | 0x2cb => {
                        let (a, b) = (doubles(ra).map(f64::from_bits), doubles(rb).map(f64::from_bits));
                        Some(of_doubles(std::array::from_fn(|n| {
                            let (a, b) = if op & 8 == 0 { (a[n], b[n]) } else { (a[n].abs(), b[n].abs()) };
                            let yes = if op & 0x100 == 0 { a > b } else { a == b };
                            if yes { u64::MAX } else { 0 }
                        })))
                    }
                    0x3ba => {
                        self.status = ra;
                        None
                    }
                    0x398 => Some(self.status),
                    _ => return Some(Stop::Unknown(word)),
                },
            }
        };
        if let Some(value) = value {
            self.r[t] = value;
        }
        self.pc = next;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{Spu, Stop, first, of_words, scalar, words};

    /// Runs the instructions given from the start of the store, until a stop.
    fn run(spu: &mut Spu, program: &[u32]) -> Stop {
        for (n, word) in program.iter().enumerate() {
            spu.store[n * 4..n * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        spu.pc = 0;
        spu.run(1000)
    }

    /// An instruction of two registers in and one out.
    fn rr(op: u32, t: u32, a: u32, b: u32) -> u32 {
        op << 21 | b << 14 | a << 7 | t
    }

    #[test]
    fn constants_sums_and_a_stop_with_its_code() {
        let mut spu = Spu::new();
        // il 3, -2; ila 4, 0x12345; a 5, 3, 4; sf 6, 3, 4; stop 0x102
        let stop =
            run(&mut spu, &[0x081 << 23 | 0xfffe << 7 | 3, 0x21 << 25 | 0x12345 << 7 | 4, rr(0x0c0, 5, 3, 4), rr(0x040, 6, 3, 4), 0x102]);
        assert_eq!((stop, spu.pc, spu.steps), (Stop::Signal(0x102), 16, 4));
        assert_eq!(words(spu.r[3]), [0xffff_fffe; 4]);
        assert_eq!(words(spu.r[5]), [0x12343; 4]);
        assert_eq!(words(spu.r[6]), [0x12347; 4], "the second from the first, the other way about");
    }

    #[test]
    fn a_register_is_kept_and_loaded_whole_at_sixteen_bytes() {
        let mut spu = Spu::new();
        spu.r[1] = scalar(0x1000);
        spu.r[2] = 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff;
        // stqd 2, 32(1); lqd 3, 32(1); lqa 4, 0x1020 (in words); stop
        let stop =
            run(&mut spu, &[0x24 << 24 | 2 << 14 | 1 << 7 | 2, 0x34 << 24 | 2 << 14 | 1 << 7 | 3, 0x061 << 23 | (0x1024 / 4) << 7 | 4, 0]);
        assert_eq!(stop, Stop::Signal(0));
        assert_eq!(spu.store[0x1020..0x1024], [0x00, 0x11, 0x22, 0x33]);
        assert_eq!((spu.r[3], spu.r[4]), (spu.r[2], spu.r[2]), "the low bits of an address are dropped");
    }

    #[test]
    fn bytes_are_picked_by_a_pattern_and_bits_chosen_by_a_mask() {
        let mut spu = Spu::new();
        spu.r[1] = 0x0001_0203_0405_0607_0809_0a0b_0c0d_0e0f;
        spu.r[2] = 0x1011_1213_1415_1617_1819_1a1b_1c1d_1e1f;
        spu.r[3] = 0x1f00_100f_80c0_e003_0303_0303_0303_0303;
        spu.r[4] = 0xffff_0000_ffff_0000_ffff_0000_ffff_0000;
        // shufb 5, 1, 2, 3; selb 6, 1, 2, 4; stop
        let stop = run(&mut spu, &[0xb << 28 | 5 << 21 | 2 << 14 | 1 << 7 | 3, 0x8 << 28 | 6 << 21 | 2 << 14 | 1 << 7 | 4, 0]);
        assert_eq!(stop, Stop::Signal(0));
        assert_eq!(spu.r[5], 0x1f00_100f_00ff_8003_0303_0303_0303_0303);
        assert_eq!(spu.r[6], 0x1011_0203_1415_0607_1819_0a0b_1c1d_0e0f);
    }

    #[test]
    fn the_whole_register_shifts_and_turns_by_bytes_and_bits() {
        let mut spu = Spu::new();
        spu.r[1] = 0x0001_0203_0405_0607_0809_0a0b_0c0d_0e0f;
        spu.r[2] = scalar(3);
        spu.r[3] = scalar(-3i32 as u32);
        // shlqby 4, 1, 2; rotqby 5, 1, 2; rotqmby 6, 1, 3; shlqbyi 7, 1, 17; rotqmbii 8, 1, -4; stop
        let program = [rr(0x1df, 4, 1, 2), rr(0x1dc, 5, 1, 2), rr(0x1dd, 6, 1, 3), rr(0x1ff, 7, 1, 17), rr(0x1f9, 8, 1, 0x7c), 0];
        assert_eq!(run(&mut spu, &program), Stop::Signal(0));
        assert_eq!(spu.r[4], 0x0304_0506_0708_090a_0b0c_0d0e_0f00_0000);
        assert_eq!(spu.r[5], 0x0304_0506_0708_090a_0b0c_0d0e_0f00_0102);
        assert_eq!(spu.r[6], 0x0000_0000_0102_0304_0506_0708_090a_0b0c);
        assert_eq!(spu.r[7], 0, "by more bytes than there are");
        assert_eq!(spu.r[8], spu.r[1] >> 4);
    }

    #[test]
    fn a_value_is_put_in_a_register_by_the_pattern_its_address_makes() {
        let mut spu = Spu::new();
        spu.r[1] = scalar(0x1006);
        // cbd 2, 0(1); chd 3, 0(1); cwd 4, 0(1); cdd 5, 0(1); stop
        let program = [rr(0x1f4, 2, 1, 0), rr(0x1f5, 3, 1, 0), rr(0x1f6, 4, 1, 0), rr(0x1f7, 5, 1, 0), 0];
        assert_eq!(run(&mut spu, &program), Stop::Signal(0));
        assert_eq!(spu.r[2], 0x1011_1213_1415_0317_1819_1a1b_1c1d_1e1f);
        assert_eq!(spu.r[3], 0x1011_1213_1415_0203_1819_1a1b_1c1d_1e1f);
        assert_eq!(spu.r[4], 0x1011_1213_0001_0203_1819_1a1b_1c1d_1e1f);
        assert_eq!(spu.r[5], 0x0001_0203_0405_0607_1819_1a1b_1c1d_1e1f);
    }

    #[test]
    fn a_branch_keeps_where_it_came_from_and_a_test_takes_it_or_not() {
        let mut spu = Spu::new();
        // 0: brsl 0, +3 (to 12); 4: stop 1; 8: stop 2; 12: il 3, 0; 16: brz 3, -2 (to 8); 20: stop 3
        let program = [0x066 << 23 | 3 << 7, 1, 2, 0x081 << 23 | 3, 0x040 << 23 | 0xfffe << 7 | 3, 3];
        assert_eq!(run(&mut spu, &program), Stop::Signal(2));
        assert_eq!((first(spu.r[0]), spu.pc), (4, 8));
    }

    #[test]
    fn comparisons_make_masks_and_a_carry_is_a_one() {
        let mut spu = Spu::new();
        spu.r[1] = of_words([5, 0xffff_ffff, 0x8000_0000, 7]);
        spu.r[2] = of_words([5, 1, 1, 9]);
        // ceq 3, 1, 2; cgt 4, 1, 2; clgt 5, 1, 2; cg 6, 1, 2; bg 7, 1, 2; stop
        let program = [rr(0x3c0, 3, 1, 2), rr(0x240, 4, 1, 2), rr(0x2c0, 5, 1, 2), rr(0x0c2, 6, 1, 2), rr(0x042, 7, 1, 2), 0];
        assert_eq!(run(&mut spu, &program), Stop::Signal(0));
        assert_eq!(words(spu.r[3]), [u32::MAX, 0, 0, 0]);
        assert_eq!(words(spu.r[4]), [0, 0, 0, 0]);
        assert_eq!(words(spu.r[5]), [0, u32::MAX, u32::MAX, 0]);
        assert_eq!(words(spu.r[6]), [0, 1, 0, 0]);
        assert_eq!(words(spu.r[7]), [1, 0, 0, 1], "one where taking the first from the second borrows nothing");
    }

    #[test]
    fn floats_multiply_and_add_and_turn_to_integers_by_a_scale() {
        let mut spu = Spu::new();
        let floats = |values: [f32; 4]| of_words(values.map(f32::to_bits));
        spu.r[1] = floats([1.5, -2.0, 0.25, 100.0]);
        spu.r[2] = floats([2.0, 2.0, 4.0, 0.5]);
        spu.r[3] = floats([1.0, 1.0, 1.0, 1.0]);
        spu.r[9] = of_words([3, 0xffff_fffe, 0, 256]);
        // fma 4, 1, 2, 3; cflts 5, 1, 0; cflts 6, 1, 1; csflt 7, 9, 0; a channel
        let program = [
            0xe << 28 | 4 << 21 | 2 << 14 | 1 << 7 | 3,
            0x1d8 << 22 | 173 << 14 | 1 << 7 | 5,
            0x1d8 << 22 | 172 << 14 | 1 << 7 | 6,
            0x1da << 22 | 155 << 14 | 9 << 7 | 7,
            rr(0x00d, 3, 0, 0),
        ];
        assert_eq!(run(&mut spu, &program), Stop::Channel);
        assert_eq!(spu.r[4], floats([4.0, -3.0, 2.0, 51.0]));
        assert_eq!(words(spu.r[5]), [1, -2i32 as u32, 0, 100]);
        assert_eq!(words(spu.r[6]), [3, -4i32 as u32, 0, 200]);
        assert_eq!(spu.r[7], floats([3.0, -2.0, 0.0, 256.0]));
        assert_eq!(spu.pc, 16, "the channel's instruction is the kernel's to finish");
    }
}
