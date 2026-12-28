//! A vector unit: its registers, its memories and the instructions the main core runs on it.
//!
//! In macro mode the core's coprocessor 2 instructions are the unit's own, one at a time: the
//! upper pipeline's with the same fields, and of the lower one's those that move and divide.

use super::float;

mod micro;
pub mod native;

/// The accumulator's place in an operation's target.
const ACC: usize = 32;
/// The status register's flags of one operation, and the bits their sticky copies are above.
const STICKY: u32 = 6;

/// The control registers, as `cfc2` and `ctc2` number them after the 16 integer registers.
const STATUS: usize = 16;
const MAC: usize = 17;
const CLIP: usize = 18;
const R: usize = 20;
const I: usize = 21;
const Q: usize = 22;

pub struct Vu {
    /// The float registers, and the accumulator after them.
    f: [[u32; 4]; 33],
    vi: [u16; 16],
    q: u32,
    i: u32,
    r: u32,
    mac: u32,
    clip: u32,
    status: u32,
    /// The registers that only keep what is written.
    kept: [u32; 32],
    p: u32,
    /// What the interface in front of the unit gives a program: its buffer, and a count.
    pub top: u16,
    pub itop: u16,
    /// The programs run, their pairs, and those given up.
    pub ran: [u64; 3],
    /// The byte of the next pair of a program.
    pc: usize,
    pipeline: micro::Pipeline,
    native: native::Native,
    /// The program memory may have been written since a program last ran.
    pub changed: bool,
    /// The data and the program.
    pub memory: Vec<u8>,
    pub program: Vec<u8>,
}

/// What an operation adds, takes away or multiplies by: a register, one lane of it, `Q` or `I`.
#[derive(Clone, Copy)]
enum With {
    Lanes,
    Broadcast(usize),
    Q,
    I,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Madd,
    Msub,
    Max,
    Min,
}

impl Vu {
    /// A unit with `size` bytes of each memory.
    pub fn new(size: usize) -> Self {
        let mut f = [[0; 4]; 33];
        f[0][3] = 0x3f80_0000;
        Self {
            f,
            vi: [0; 16],
            q: 0,
            i: 0,
            r: 0,
            mac: 0,
            clip: 0,
            status: 0,
            kept: [0; 32],
            p: 0,
            top: 0,
            itop: 0,
            ran: [0; 3],
            pc: 0,
            pipeline: micro::Pipeline::default(),
            native: native::Native::default(),
            changed: true,
            memory: vec![0; size],
            program: vec![0; size],
        }
    }

    pub fn vf(&self, n: usize) -> u128 {
        self.f[n].iter().rev().fold(0, |out, &lane| out << 32 | u128::from(lane))
    }

    pub fn set_vf(&mut self, n: usize, value: u128) {
        if n != 0 {
            self.f[n] = std::array::from_fn(|lane| (value >> (32 * lane)) as u32);
        }
    }

    pub fn control(&self, n: usize) -> u32 {
        match n {
            0..=15 => u32::from(self.vi[n]),
            STATUS => self.status,
            MAC => self.mac,
            CLIP => self.clip,
            R => self.r,
            I => self.i,
            Q => self.q,
            26 => (self.pc / 8) as u32,
            // The units' state: a program is run to its end at once.
            29 => 0,
            _ => self.kept[n],
        }
    }

    pub fn set_control(&mut self, n: usize, value: u32) {
        match n {
            0 | MAC | 26 | 29 => {}
            1..=15 => self.vi[n] = value as u16,
            // Only the sticky flags are the program's to write.
            STATUS => self.status = self.status & 0x3f | value & 0xfc0,
            CLIP => self.clip = value & 0xff_ffff,
            R => self.r = value & 0x7f_ffff | 0x3f80_0000,
            I => self.i = value,
            Q => self.q = value,
            _ => self.kept[n] = value,
        }
    }

    fn write(&mut self, to: usize, lanes: u32, value: [u32; 4]) {
        if to != 0 {
            for (lane, value) in value.into_iter().enumerate() {
                if lanes & 8 >> lane != 0 {
                    self.f[to][lane] = value;
                }
            }
        }
    }

    /// One operation of the upper pipeline on the lanes, with the flags it leaves.
    fn operate(&mut self, op: Op, with: With, to: usize, word: u32) {
        let (lanes, ft, fs) = fields(word);
        let a = self.f[fs];
        let b = match with {
            With::Lanes => self.f[ft],
            With::Broadcast(lane) => [self.f[ft][lane]; 4],
            With::Q => [self.q; 4],
            With::I => [self.i; 4],
        };
        if matches!(op, Op::Max | Op::Min) {
            let pick = if op == Op::Max { float::max } else { float::min };
            self.write(to, lanes, std::array::from_fn(|n| pick(a[n], b[n])));
            return;
        }
        let acc = self.f[ACC];
        let results = std::array::from_fn(|n| match op {
            Op::Add => float::add(a[n], b[n]),
            Op::Sub => float::sub(a[n], b[n]),
            Op::Mul => float::mul(a[n], b[n]),
            Op::Madd => float::add(acc[n], float::mul(a[n], b[n]).value),
            _ => float::sub(acc[n], float::mul(a[n], b[n]).value),
        });
        self.flags(lanes, &results);
        self.write(to, lanes, results.map(|result| result.value));
    }

    /// The flags of the lanes written: the MAC register by lane, the status of them together.
    fn flags(&mut self, lanes: u32, results: &[float::Result; 4]) {
        self.mac = 0;
        for (lane, result) in results.iter().enumerate() {
            let bit = 8 >> lane;
            if lanes & bit != 0 {
                let set = |on: bool, group: u32| if on { bit << (4 * group) } else { 0 };
                self.mac |= set(float::zero(result.value), 0)
                    | set(result.value >> 31 != 0, 1)
                    | set(result.underflow, 2)
                    | set(result.overflow, 3);
            }
        }
        let now = (0..4).fold(0, |out, group| out | u32::from(self.mac >> (4 * group) & 15 != 0) << group);
        self.status = self.status & !0xf | now | now << STICKY;
    }

    /// The flags of a division: invalid and by zero.
    fn division(&mut self, invalid: bool, by_zero: bool) {
        let now = u32::from(invalid) << 4 | u32::from(by_zero) << 5;
        self.status = self.status & !0x30 | now | now << STICKY;
    }

    /// An instruction of coprocessor 2 that is the unit's own.
    pub fn macro_mode(&mut self, word: u32) {
        let (fd, is, it) = ((word >> 6 & 31) as usize, (word >> 11 & 15) as usize, (word >> 16 & 15) as usize);
        let integer = |this: &mut Self, value: u16| {
            if fd & 15 != 0 {
                this.vi[fd & 15] = value;
            }
        };
        match word & 63 {
            48 => integer(self, self.vi[is].wrapping_add(self.vi[it])),
            49 => integer(self, self.vi[is].wrapping_sub(self.vi[it])),
            // The immediate is where the target's field is, and the target where `it` is.
            50 if it != 0 => {
                let by = ((word >> 6 & 31) << 27).cast_signed() >> 27;
                self.vi[it] = self.vi[is].wrapping_add(by as u16);
            }
            52 => integer(self, self.vi[is] & self.vi[it]),
            53 => integer(self, self.vi[is] | self.vi[it]),
            // A program of the unit's own, here or where a control register says.
            56 => self.run(Some((word >> 6) as u16), &mut |_, _| {}),
            57 => self.run(Some(self.kept[27] as u16), &mut |_, _| {}),
            60..=63 => self.second(word),
            0..=47 => self.upper(word),
            _ => {}
        }
    }

    /// The upper pipeline's operations with a target register.
    fn upper(&mut self, word: u32) {
        let fd = (word >> 6 & 31) as usize;
        let lane = With::Broadcast((word & 3) as usize);
        let (op, with) = match word & 63 {
            0..=3 => (Op::Add, lane),
            4..=7 => (Op::Sub, lane),
            8..=11 => (Op::Madd, lane),
            12..=15 => (Op::Msub, lane),
            16..=19 => (Op::Max, lane),
            20..=23 => (Op::Min, lane),
            24..=27 => (Op::Mul, lane),
            28 => (Op::Mul, With::Q),
            29 => (Op::Max, With::I),
            30 => (Op::Mul, With::I),
            31 => (Op::Min, With::I),
            32 => (Op::Add, With::Q),
            33 => (Op::Madd, With::Q),
            34 => (Op::Add, With::I),
            35 => (Op::Madd, With::I),
            36 => (Op::Sub, With::Q),
            37 => (Op::Msub, With::Q),
            38 => (Op::Sub, With::I),
            39 => (Op::Msub, With::I),
            40 => (Op::Add, With::Lanes),
            41 => (Op::Madd, With::Lanes),
            42 => (Op::Mul, With::Lanes),
            43 => (Op::Max, With::Lanes),
            44 => (Op::Sub, With::Lanes),
            45 => (Op::Msub, With::Lanes),
            46 => return self.outer(word, fd, true),
            _ => (Op::Min, With::Lanes),
        };
        self.operate(op, with, fd, word);
    }

    /// The outer product's halves: into the accumulator, or taken from it.
    fn outer(&mut self, word: u32, to: usize, subtract: bool) {
        let (_, ft, fs) = fields(word);
        let (a, b, acc) = (self.f[fs], self.f[ft], self.f[ACC]);
        let results = std::array::from_fn(|n| {
            let n = n.min(2);
            let product = float::mul(a[(n + 1) % 3], b[(n + 2) % 3]);
            if subtract { float::sub(acc[n], product.value) } else { product }
        });
        self.flags(0xe, &results);
        self.write(to, 0xe, results.map(|result| result.value));
    }

    /// The operations whose code is in two fields.
    #[allow(clippy::too_many_lines)]
    fn second(&mut self, word: u32) {
        let (lanes, ft, fs) = fields(word);
        let (is, it) = (fs & 15, ft & 15);
        let lane = With::Broadcast((word & 3) as usize);
        let (a, b) = (self.f[fs], self.f[ft]);
        // The lane a division takes from each operand.
        let (from, to) = ((word >> 21 & 3) as usize, (word >> 23 & 3) as usize);
        let points = [0, 4, 12, 15];
        let point = points[(word & 3) as usize];
        let (op, with) = match word >> 4 & 0x7c | word & 3 {
            0..=3 => (Op::Add, lane),
            4..=7 => (Op::Sub, lane),
            8..=11 => (Op::Madd, lane),
            12..=15 => (Op::Msub, lane),
            16..=19 => return self.write(ft, lanes, a.map(|value| float::from_int(value, point))),
            20..=23 => return self.write(ft, lanes, a.map(|value| float::to_int(value, point))),
            24..=27 => (Op::Mul, lane),
            28 => (Op::Mul, With::Q),
            29 => return self.write(ft, lanes, a.map(|value| value & 0x7fff_ffff)),
            30 => (Op::Mul, With::I),
            31 => {
                let limit = float::ordered(b[3] & 0x7fff_ffff);
                let judged = (0..3).fold(0, |out, n| {
                    let value = float::ordered(a[n]);
                    out | u32::from(value > limit) << (2 * n) | u32::from(value < -limit) << (2 * n + 1)
                });
                self.clip = (self.clip << 6 | judged) & 0xff_ffff;
                return;
            }
            32 => (Op::Add, With::Q),
            33 => (Op::Madd, With::Q),
            34 => (Op::Add, With::I),
            35 => (Op::Madd, With::I),
            36 => (Op::Sub, With::Q),
            37 => (Op::Msub, With::Q),
            38 => (Op::Sub, With::I),
            39 => (Op::Msub, With::I),
            40 => (Op::Add, With::Lanes),
            41 => (Op::Madd, With::Lanes),
            42 => (Op::Mul, With::Lanes),
            44 => (Op::Sub, With::Lanes),
            45 => (Op::Msub, With::Lanes),
            46 => return self.outer(word, ACC, false),
            48 => return self.write(ft, lanes, a),
            49 => return self.write(ft, lanes, [a[1], a[2], a[3], a[0]]),
            52 => {
                let value = self.load(self.vi[is]);
                self.write(ft, lanes, value);
                return self.step(is, 1);
            }
            53 => {
                self.store(self.vi[it], lanes, a);
                return self.step(it, 1);
            }
            54 => {
                self.step(is, u16::MAX);
                let value = self.load(self.vi[is]);
                return self.write(ft, lanes, value);
            }
            55 => {
                self.step(it, u16::MAX);
                return self.store(self.vi[it], lanes, a);
            }
            56 => {
                let (n, d) = (a[from], b[to]);
                self.division(float::zero(n) && float::zero(d), !float::zero(n) && float::zero(d));
                self.q = float::div(n, d);
                return;
            }
            57 => {
                self.division(b[to] >> 31 != 0 && !float::zero(b[to]), false);
                self.q = float::sqrt(b[to]);
                return;
            }
            58 => {
                let (n, d) = (a[from], b[to]);
                self.division(d >> 31 != 0 && !float::zero(d) || float::zero(n) && float::zero(d), !float::zero(n) && float::zero(d));
                self.q = float::rsqrt(n, d);
                return;
            }
            60 => {
                if it != 0 {
                    self.vi[it] = a[from] as u16;
                }
                return;
            }
            61 => return self.write(ft, lanes, [i32::from(self.vi[is].cast_signed()).cast_unsigned(); 4]),
            62 => {
                let value = self.load(self.vi[is]);
                if let Some(lane) = (0..4).find(|lane| lanes & 8 >> lane != 0)
                    && it != 0
                {
                    self.vi[it] = value[lane] as u16;
                }
                return;
            }
            63 => return self.store(self.vi[is], lanes, [u32::from(self.vi[it]); 4]),
            64 => {
                let bit = (self.r >> 4 ^ self.r >> 22) & 1;
                self.r = (self.r << 1 | bit) & 0x7f_ffff | 0x3f80_0000;
                return self.write(ft, lanes, [self.r; 4]);
            }
            65 => return self.write(ft, lanes, [self.r; 4]),
            66 => {
                self.r = a[from] & 0x7f_ffff | 0x3f80_0000;
                return;
            }
            67 => {
                self.r = (self.r ^ a[from]) & 0x7f_ffff | 0x3f80_0000;
                return;
            }
            _ => return,
        };
        self.operate(op, with, ACC, word);
    }

    fn step(&mut self, n: usize, by: u16) {
        if n != 0 {
            self.vi[n] = self.vi[n].wrapping_add(by);
        }
    }

    /// The four words at a quadword's address, which goes round the memory.
    fn load(&self, at: u16) -> [u32; 4] {
        let at = usize::from(at) * 16 % self.memory.len();
        std::array::from_fn(|n| {
            let word = &self.memory[at + 4 * n..at + 4 * n + 4];
            u32::from_le_bytes([word[0], word[1], word[2], word[3]])
        })
    }

    fn store(&mut self, at: u16, lanes: u32, value: [u32; 4]) {
        let at = usize::from(at) * 16 % self.memory.len();
        for (n, value) in value.into_iter().enumerate() {
            if lanes & 8 >> n != 0 {
                self.memory[at + 4 * n..at + 4 * n + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
    }
}

/// The lanes an operation writes (8 the first), and its two sources.
fn fields(word: u32) -> (u32, usize, usize) {
    (word >> 21 & 15, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: u32 = 0x3f80_0000;
    const TWO: u32 = 0x4000_0000;

    fn pack(lanes: [u32; 4]) -> u128 {
        lanes.iter().rev().fold(0, |out, &lane| out << 32 | u128::from(lane))
    }

    fn word(lanes: u32, ft: u32, fs: u32, fd: u32, op: u32) -> u32 {
        lanes << 21 | ft << 16 | fs << 11 | fd << 6 | op
    }

    #[test]
    fn the_first_register_is_the_unit_vector() {
        let mut vu = Vu::new(0x1000);
        vu.set_vf(0, 5);
        assert_eq!(vu.vf(0), pack([0, 0, 0, ONE]));
    }

    #[test]
    fn an_operation_writes_its_lanes_and_flags_them() {
        let mut vu = Vu::new(0x1000);
        vu.set_vf(1, pack([ONE, TWO, ONE, ONE]));
        vu.set_vf(2, pack([ONE, ONE, ONE, ONE]));
        // `vsub.xy vf3, vf1, vf2`: zero in x, one in y.
        vu.macro_mode(word(0xc, 2, 1, 3, 44));
        assert_eq!(vu.vf(3), pack([0, ONE, 0, 0]));
        assert_eq!((vu.control(MAC), vu.control(STATUS)), (8, 1 | 1 << STICKY));
    }

    #[test]
    fn a_store_goes_on_to_the_next_quadword() {
        let mut vu = Vu::new(0x1000);
        vu.set_vf(1, pack([ONE, TWO, ONE, TWO]));
        // `vsqi.xyzw vf1, (vi2++)`: the code 53 in its two fields.
        vu.macro_mode(word(0xf, 2, 1, 53 >> 2, 60 | 53 & 3));
        assert_eq!(vu.control(2), 1);
        assert_eq!(vu.load(0), [ONE, TWO, ONE, TWO]);
    }
}
