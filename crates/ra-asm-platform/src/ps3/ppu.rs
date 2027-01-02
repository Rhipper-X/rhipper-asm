//! The `PlayStation 3`'s main processor as a program sees it: a 64-bit PowerPC with a float unit
//! and a vector unit, run in 64-bit mode over a process's memory, whose addresses are 32 bits.
//!
//! What a program cannot reach is not here: the supervisor's registers and instructions. A system
//! call (`sc`) and a trap stop the run, for whoever runs the processor to answer.
//!
//! The float unit rounds to nearest whatever mode the status register names, but in a conversion
//! to a whole number; and it does not keep the status register's flags of the last result.

use std::cell::Cell;

use super::memory::Memory;

/// A vector register, its bytes as memory has them: element 0 first.
pub type Vector = [u8; 16];

/// Why a run stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// It ran the instructions it was given.
    Budget,
    /// A system call; the counter is past it.
    Call,
    /// A trap whose condition held, at the counter.
    Trap,
    /// An address that is not mapped, used by the instruction at the counter.
    Fault(u32),
    /// An instruction this does not have, at the counter.
    Unknown(u32),
}

/// The number a float operation makes of nothing.
const NAN: u64 = 0x7ff8_0000_0000_0000;
/// The size of what `dcbz` clears.
const LINE: u32 = 128;

/// The address of the function `RAS_PS3_WATCH` names in hexadecimal, or zero.
fn watched() -> u32 {
    static WATCHED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *WATCHED.get_or_init(|| {
        std::env::var("RAS_PS3_WATCH").ok().and_then(|text| u32::from_str_radix(text.trim_start_matches("0x"), 16).ok()).unwrap_or(0)
    })
}

/// Its fields are in the order written, at places [`LAYOUT`] says: code compiled for the host
/// reads and writes them where they are.
#[repr(C)]
pub struct Ppu {
    pub r: [u64; 32],
    pub f: [f64; 32],
    pub v: [Vector; 32],
    pub pc: u32,
    pub lr: u64,
    pub ctr: u64,
    pub cr: u32,
    /// The fixed-point exception register's three bits, and its count of bytes.
    pub so: bool,
    pub ov: bool,
    pub ca: bool,
    pub count: u8,
    pub fpscr: u32,
    pub vscr: u32,
    pub vrsave: u32,
    /// The time base, which whoever runs the processor moves.
    pub time: u64,
    /// Whether an `lwarx` or an `ldarx` holds, and the address and the value of the last, until a
    /// store ends it.
    pub reserved: bool,
    pub reserved_at: u32,
    pub reserved_value: u64,
    pub steps: u64,
    /// What compiled code is handed with the processor: the count of `steps` it may run to, and
    /// where the table of the memory's pages is ([`super::memory::Memory::tops`]).
    pub limit: u64,
    pub pages: usize,
    /// Its last run ended, its instructions spent, at a place it had not branched to.
    pub(super) cut: bool,
}

/// Where each part of a [`Ppu`] is from its start, in bytes, for whoever compiles code that works
/// on one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub r: usize,
    pub f: usize,
    pub v: usize,
    pub pc: usize,
    pub lr: usize,
    pub ctr: usize,
    pub cr: usize,
    pub so: usize,
    pub ov: usize,
    pub ca: usize,
    pub count: usize,
    pub fpscr: usize,
    pub vscr: usize,
    pub vrsave: usize,
    pub time: usize,
    pub reserved: usize,
    pub reserved_at: usize,
    pub reserved_value: usize,
    pub steps: usize,
    pub limit: usize,
    pub pages: usize,
}

pub const LAYOUT: Layout = Layout {
    r: std::mem::offset_of!(Ppu, r),
    f: std::mem::offset_of!(Ppu, f),
    v: std::mem::offset_of!(Ppu, v),
    pc: std::mem::offset_of!(Ppu, pc),
    lr: std::mem::offset_of!(Ppu, lr),
    ctr: std::mem::offset_of!(Ppu, ctr),
    cr: std::mem::offset_of!(Ppu, cr),
    so: std::mem::offset_of!(Ppu, so),
    ov: std::mem::offset_of!(Ppu, ov),
    ca: std::mem::offset_of!(Ppu, ca),
    count: std::mem::offset_of!(Ppu, count),
    fpscr: std::mem::offset_of!(Ppu, fpscr),
    vscr: std::mem::offset_of!(Ppu, vscr),
    vrsave: std::mem::offset_of!(Ppu, vrsave),
    time: std::mem::offset_of!(Ppu, time),
    reserved: std::mem::offset_of!(Ppu, reserved),
    reserved_at: std::mem::offset_of!(Ppu, reserved_at),
    reserved_value: std::mem::offset_of!(Ppu, reserved_value),
    steps: std::mem::offset_of!(Ppu, steps),
    limit: std::mem::offset_of!(Ppu, limit),
    pages: std::mem::offset_of!(Ppu, pages),
};

impl Default for Ppu {
    fn default() -> Self {
        Self::new()
    }
}

fn mask(begin: u32, end: u32) -> u64 {
    let (from, to) = (u64::MAX >> begin, u64::MAX << (63 - end));
    if begin <= end { from & to } else { from | to }
}

fn sum(a: u64, b: u64, carry: bool) -> (u64, bool) {
    let (first, one) = a.overflowing_add(b);
    let (second, two) = first.overflowing_add(u64::from(carry));
    (second, one || two)
}

/// The result of a float operation: a number that is not one is the first operand's that is not
/// one, made quiet, or the processor's own.
fn float(result: f64, operands: &[f64]) -> f64 {
    if !result.is_nan() {
        return result;
    }
    match operands.iter().find(|operand| operand.is_nan()) {
        Some(operand) => f64::from_bits(operand.to_bits() | 0x0008_0000_0000_0000),
        None => f64::from_bits(NAN),
    }
}

/// A float as a whole number of `bits` bits, rounded as the mode says and kept within them.
fn whole(value: f64, mode: u32, bits: u32) -> u64 {
    let (low, high) = if bits == 32 { (f64::from(i32::MIN), f64::from(i32::MAX)) } else { (i64::MIN as f64, i64::MAX as f64) };
    let least = if bits == 32 { i64::from(i32::MIN) } else { i64::MIN };
    let most = if bits == 32 { i64::from(i32::MAX) } else { i64::MAX };
    if value.is_nan() {
        return least as u64;
    }
    let rounded = match mode {
        0 => value.round_ties_even(),
        1 => value.trunc(),
        2 => value.ceil(),
        _ => value.floor(),
    };
    if rounded <= low {
        least as u64
    } else if rounded >= high {
        most as u64
    } else {
        rounded as i64 as u64
    }
}

fn half(v: &Vector, n: usize) -> u16 {
    u16::from_be_bytes([v[2 * n], v[2 * n + 1]])
}

fn word(v: &Vector, n: usize) -> u32 {
    u32::from_be_bytes([v[4 * n], v[4 * n + 1], v[4 * n + 2], v[4 * n + 3]])
}

fn of_halves(f: impl Fn(usize) -> u16) -> Vector {
    let mut out = [0; 16];
    (0..8).for_each(|n| out[2 * n..2 * n + 2].copy_from_slice(&f(n).to_be_bytes()));
    out
}

fn of_words(f: impl Fn(usize) -> u32) -> Vector {
    let mut out = [0; 16];
    (0..4).for_each(|n| out[4 * n..4 * n + 4].copy_from_slice(&f(n).to_be_bytes()));
    out
}

fn bytes(a: &Vector, b: &Vector, f: impl Fn(u8, u8) -> u8) -> Vector {
    std::array::from_fn(|n| f(a[n], b[n]))
}

fn halves(a: &Vector, b: &Vector, f: impl Fn(u16, u16) -> u16) -> Vector {
    of_halves(|n| f(half(a, n), half(b, n)))
}

fn words(a: &Vector, b: &Vector, f: impl Fn(u32, u32) -> u32) -> Vector {
    of_words(|n| f(word(a, n), word(b, n)))
}

/// A result of the vector unit's floats: if an operand is not a number it is the first such, made
/// quiet, and what the unit makes of nothing is its own.
fn single(result: f32, operands: &[f32]) -> f32 {
    match operands.iter().find(|operand| operand.is_nan()) {
        Some(operand) => f32::from_bits(operand.to_bits() | 0x0040_0000),
        None if result.is_nan() => f32::from_bits(0x7fc0_0000),
        None => result,
    }
}

fn floats(a: &Vector, b: &Vector, f: impl Fn(f32, f32) -> f32) -> Vector {
    of_words(|n| {
        let (p, q) = (f32::from_bits(word(a, n)), f32::from_bits(word(b, n)));
        single(f(p, q), &[p, q]).to_bits()
    })
}

/// The sign-extended value of a byte, of a halfword and of a word.
fn sb(x: u8) -> i64 {
    i64::from(x as i8)
}

fn sh(x: u16) -> i64 {
    i64::from(x as i16)
}

fn sw(x: u32) -> i64 {
    i64::from(x as i32)
}

impl Ppu {
    pub fn new() -> Self {
        Self {
            r: [0; 32],
            f: [0.0; 32],
            v: [[0; 16]; 32],
            pc: 0,
            lr: 0,
            ctr: 0,
            cr: 0,
            so: false,
            ov: false,
            ca: false,
            count: 0,
            fpscr: 0,
            vscr: 0,
            vrsave: 0,
            time: 0,
            reserved: false,
            reserved_at: 0,
            reserved_value: 0,
            steps: 0,
            limit: 0,
            pages: 0,
            cut: false,
        }
    }

    /// The fixed-point exception register, whole.
    pub fn xer(&self) -> u64 {
        u64::from(self.so) << 31 | u64::from(self.ov) << 30 | u64::from(self.ca) << 29 | u64::from(self.count & 0x7f)
    }

    pub fn set_xer(&mut self, value: u64) {
        (self.so, self.ov, self.ca) = (value >> 31 & 1 != 0, value >> 30 & 1 != 0, value >> 29 & 1 != 0);
        self.count = (value & 0x7f) as u8;
    }

    /// Forgets the reservation, as a switch to another thread does.
    pub fn forget(&mut self) {
        self.reserved = false;
    }

    fn field(&mut self, n: u32, value: u32) {
        let shift = 28 - 4 * n;
        self.cr = self.cr & !(0xf << shift) | value << shift;
    }

    /// Records a result in the first field of the condition register.
    fn record(&mut self, value: u64) {
        let value = value as i64;
        let bits = if value < 0 {
            8
        } else if value > 0 {
            4
        } else {
            2
        };
        self.field(0, bits | u32::from(self.so));
    }

    fn compare<T: Ord>(&mut self, n: u32, a: T, b: T) {
        let bits = match a.cmp(&b) {
            std::cmp::Ordering::Less => 8,
            std::cmp::Ordering::Greater => 4,
            std::cmp::Ordering::Equal => 2,
        };
        self.field(n, bits | u32::from(self.so));
    }

    fn overflow(&mut self, yes: bool) {
        self.ov = yes;
        self.so |= yes;
    }

    /// Says what a watched function is called with and what it gives, for comparing a function
    /// of a rebuilt program with its original: its arguments, the text its third points at, and
    /// on its return its result and the numbers in the first registers of fractions.
    fn watch(&mut self, memory: &Memory, watched: u32) {
        static CALLS: std::sync::Mutex<Vec<(u32, u64)>> = std::sync::Mutex::new(Vec::new());
        let mut calls = CALLS.lock().expect("the watch's calls");
        if self.pc == watched {
            let text: Vec<u8> = (0..48).map_while(|n| memory.u8(self.r[5] as u32 + n)).take_while(|&byte| byte != 0).collect();
            eprintln!(
                "watch: in {:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x} f1 {} {:?}",
                self.r[3],
                self.r[4],
                self.r[5],
                self.r[6],
                self.r[7],
                self.r[8],
                self.r[9],
                self.r[10],
                self.f[1],
                String::from_utf8_lossy(&text)
            );
            calls.push((self.lr as u32, self.r[1]));
        } else if calls.last() == Some(&(self.pc, self.r[1])) {
            calls.pop();
            eprintln!("watch: out {:x} {:x} f1 {}", self.r[3], self.r[4], self.f[1]);
        }
    }

    /// Runs at most `budget` instructions.
    pub fn run(&mut self, memory: &mut Memory, budget: u64) -> Stop {
        let watched = watched();
        for _ in 0..budget {
            if watched != 0 {
                self.watch(memory, watched);
            }
            let Some(word) = memory.u32(self.pc) else { return Stop::Fault(self.pc) };
            if let Err(stop) = self.step(memory, word) {
                return stop;
            }
            self.steps += 1;
        }
        Stop::Budget
    }

    /// Whether a conditional branch is taken, counting the counter down if it says to.
    fn taken(&mut self, w: u32) -> bool {
        let (bo, bi) = (w >> 21 & 31, w >> 16 & 31);
        if bo & 4 == 0 {
            self.ctr = self.ctr.wrapping_sub(1);
        }
        let counted = bo & 4 != 0 || ((self.ctr != 0) != (bo & 2 != 0));
        let held = bo & 16 != 0 || (self.cr >> (31 - bi) & 1) == (bo >> 3 & 1);
        counted && held
    }

    fn trap(to: u32, a: i64, b: i64) -> bool {
        (to & 16 != 0 && a < b)
            || (to & 8 != 0 && a > b)
            || (to & 4 != 0 && a == b)
            || (to & 2 != 0 && (a as u64) < (b as u64))
            || (to & 1 != 0 && (a as u64) > (b as u64))
    }

    #[allow(clippy::too_many_lines)]
    fn step(&mut self, m: &mut Memory, w: u32) -> Result<(), Stop> {
        let (d, a, b) = ((w >> 21 & 31) as usize, (w >> 16 & 31) as usize, (w >> 11 & 31) as usize);
        let simm = i64::from(w as i16) as u64;
        let uimm = u64::from(w & 0xffff);
        let rc = w & 1 != 0;
        // The base of an address: zero where the register named is the first.
        let base = if a == 0 { 0 } else { self.r[a] };
        let next = self.pc.wrapping_add(4);
        macro_rules! load {
            ($at:expr, $kind:ty) => {{
                let at = $at as u32;
                <$kind>::from_be_bytes(m.load(at).ok_or(Stop::Fault(at))?)
            }};
        }
        macro_rules! store {
            ($at:expr, $value:expr) => {{
                let at = $at as u32;
                m.store(at, $value.to_be_bytes()).ok_or(Stop::Fault(at))?
            }};
        }
        match w >> 26 {
            2 => {
                if Self::trap(d as u32, self.r[a] as i64, simm as i64) {
                    return Err(Stop::Trap);
                }
            }
            3 => {
                if Self::trap(d as u32, i64::from(self.r[a] as i32), simm as i64) {
                    return Err(Stop::Trap);
                }
            }
            4 => return self.vector(m, w),
            7 => self.r[d] = (self.r[a] as i64).wrapping_mul(simm as i64) as u64,
            8 => (self.r[d], self.ca) = sum(!self.r[a], simm, true),
            10 => {
                if w >> 21 & 1 != 0 {
                    self.compare(w >> 23 & 7, self.r[a], uimm);
                } else {
                    self.compare(w >> 23 & 7, self.r[a] as u32, uimm as u32);
                }
            }
            11 => {
                if w >> 21 & 1 != 0 {
                    self.compare(w >> 23 & 7, self.r[a] as i64, simm as i64);
                } else {
                    self.compare(w >> 23 & 7, self.r[a] as i32, simm as i32);
                }
            }
            12 | 13 => {
                (self.r[d], self.ca) = sum(self.r[a], simm, false);
                if w >> 26 == 13 {
                    self.record(self.r[d]);
                }
            }
            14 => self.r[d] = base.wrapping_add(simm),
            15 => self.r[d] = base.wrapping_add(simm << 16),
            16 => {
                let target = if w & 2 != 0 { simm & !3 } else { u64::from(self.pc).wrapping_add(simm & !3) };
                let taken = self.taken(w);
                if w & 1 != 0 {
                    self.lr = u64::from(next);
                }
                if taken {
                    self.pc = target as u32;
                    return Ok(());
                }
            }
            17 => {
                self.pc = next;
                self.steps += 1;
                return Err(Stop::Call);
            }
            18 => {
                let offset = (i64::from((w & 0x03ff_fffc) as i32) << 38 >> 38) as u64;
                let target = if w & 2 != 0 { offset } else { u64::from(self.pc).wrapping_add(offset) };
                if w & 1 != 0 {
                    self.lr = u64::from(next);
                }
                self.pc = target as u32;
                return Ok(());
            }
            19 => {
                let bit = |cr: u32, n: usize| cr >> (31 - n) & 1;
                let mut logic = |f: fn(u32, u32) -> u32| {
                    let value = f(bit(self.cr, a), bit(self.cr, b)) & 1;
                    self.cr = self.cr & !(1 << (31 - d)) | value << (31 - d);
                };
                match w >> 1 & 0x3ff {
                    0 => {
                        let value = self.cr >> (28 - 4 * (w >> 18 & 7)) & 0xf;
                        self.field(w >> 23 & 7, value);
                    }
                    16 | 528 => {
                        let target = if w >> 1 & 0x3ff == 16 { self.lr } else { self.ctr };
                        // A branch to the counter does not count it down.
                        let taken = if w >> 1 & 0x3ff == 16 { self.taken(w) } else { self.taken(w | 4 << 21) };
                        if w & 1 != 0 {
                            self.lr = u64::from(next);
                        }
                        if taken {
                            self.pc = target as u32 & !3;
                            return Ok(());
                        }
                    }
                    33 => logic(|x, y| !(x | y)),
                    129 => logic(|x, y| x & !y),
                    150 => {}
                    193 => logic(|x, y| x ^ y),
                    225 => logic(|x, y| !(x & y)),
                    257 => logic(|x, y| x & y),
                    289 => logic(|x, y| !(x ^ y)),
                    417 => logic(|x, y| x | !y),
                    449 => logic(|x, y| x | y),
                    _ => return Err(Stop::Unknown(w)),
                }
            }
            20 | 21 | 23 => {
                let amount = if w >> 26 == 23 { self.r[b] as u32 & 31 } else { b as u32 };
                let turned = u64::from((self.r[d] as u32).rotate_left(amount));
                let keep = mask((w >> 6 & 31) + 32, (w >> 1 & 31) + 32);
                let turned = turned | turned << 32;
                self.r[a] = if w >> 26 == 20 { turned & keep | self.r[a] & !keep } else { turned & keep };
                if rc {
                    self.record(self.r[a]);
                }
            }
            24 => self.r[a] = self.r[d] | uimm,
            25 => self.r[a] = self.r[d] | uimm << 16,
            26 => self.r[a] = self.r[d] ^ uimm,
            27 => self.r[a] = self.r[d] ^ uimm << 16,
            28 | 29 => {
                self.r[a] = self.r[d] & if w >> 26 == 28 { uimm } else { uimm << 16 };
                self.record(self.r[a]);
            }
            30 => {
                let amount = if w >> 4 & 1 != 0 { self.r[b] as u32 & 63 } else { b as u32 | (w >> 1 & 1) << 5 };
                let edge = w >> 6 & 31 | w & 0x20;
                let turned = self.r[d].rotate_left(amount);
                self.r[a] = match if w >> 4 & 1 != 0 { 8 + (w >> 1 & 1) } else { w >> 2 & 3 } {
                    0 | 8 => turned & mask(edge, 63),
                    1 | 9 => turned & mask(0, edge),
                    2 => turned & mask(edge, 63 - amount),
                    _ => {
                        let keep = mask(edge, 63 - amount);
                        turned & keep | self.r[a] & !keep
                    }
                };
                if rc {
                    self.record(self.r[a]);
                }
            }
            31 => return self.extended(m, w),
            32..=47 => {
                let kind = w >> 26;
                let at = if kind & 1 != 0 { self.r[a] } else { base }.wrapping_add(simm);
                match kind {
                    32 | 33 => self.r[d] = u64::from(load!(at, u32)),
                    34 | 35 => self.r[d] = u64::from(load!(at, u8)),
                    36 | 37 => store!(at, self.r[d] as u32),
                    38 | 39 => store!(at, self.r[d] as u8),
                    40 | 41 => self.r[d] = u64::from(load!(at, u16)),
                    42 | 43 => self.r[d] = i64::from(load!(at, i16)) as u64,
                    44 | 45 => store!(at, self.r[d] as u16),
                    46 => {
                        let at = base.wrapping_add(simm);
                        for n in d..32 {
                            self.r[n] = u64::from(load!(at.wrapping_add(4 * (n - d) as u64), u32));
                        }
                        self.pc = next;
                        return Ok(());
                    }
                    _ => {
                        let at = base.wrapping_add(simm);
                        for n in d..32 {
                            store!(at.wrapping_add(4 * (n - d) as u64), self.r[n] as u32);
                        }
                        self.pc = next;
                        return Ok(());
                    }
                }
                if kind & 1 != 0 {
                    self.r[a] = at;
                }
            }
            48..=55 => {
                let kind = w >> 26;
                let at = if kind & 1 != 0 { self.r[a] } else { base }.wrapping_add(simm);
                match kind {
                    48 | 49 => self.f[d] = f64::from(f32::from_bits(load!(at, u32))),
                    50 | 51 => self.f[d] = f64::from_bits(load!(at, u64)),
                    52 | 53 => store!(at, (self.f[d] as f32).to_bits()),
                    _ => store!(at, self.f[d].to_bits()),
                }
                if kind & 1 != 0 {
                    self.r[a] = at;
                }
            }
            58 => {
                let at = if w & 3 == 1 { self.r[a] } else { base }.wrapping_add(simm & !3);
                match w & 3 {
                    0 | 1 => self.r[d] = load!(at, u64),
                    2 => self.r[d] = i64::from(load!(at, i32)) as u64,
                    _ => return Err(Stop::Unknown(w)),
                }
                if w & 3 == 1 {
                    self.r[a] = at;
                }
            }
            59 | 63 => return self.floating(w),
            62 => {
                let at = if w & 3 == 1 { self.r[a] } else { base }.wrapping_add(simm & !3);
                if w & 2 != 0 {
                    return Err(Stop::Unknown(w));
                }
                store!(at, self.r[d]);
                if w & 3 == 1 {
                    self.r[a] = at;
                }
            }
            _ => return Err(Stop::Unknown(w)),
        }
        self.pc = next;
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn extended(&mut self, m: &mut Memory, w: u32) -> Result<(), Stop> {
        let (d, a, b) = ((w >> 21 & 31) as usize, (w >> 16 & 31) as usize, (w >> 11 & 31) as usize);
        let rc = w & 1 != 0;
        let base = if a == 0 { 0 } else { self.r[a] };
        let at = base.wrapping_add(self.r[b]);
        let next = self.pc.wrapping_add(4);
        let code = w >> 1 & 0x3ff;
        macro_rules! load {
            ($at:expr, $kind:ty) => {{
                let at = $at as u32;
                <$kind>::from_be_bytes(m.load(at).ok_or(Stop::Fault(at))?)
            }};
        }
        macro_rules! store {
            ($at:expr, $value:expr) => {{
                let at = $at as u32;
                m.store(at, $value.to_be_bytes()).ok_or(Stop::Fault(at))?
            }};
        }
        // The arithmetic that may record an overflow, by its nine bits.
        let (x, y) = (self.r[a], self.r[b]);
        let oe = w >> 10 & 1 != 0;
        let arithmetic = match code & 0x1ff {
            8 | 10 | 40 | 136 | 138 | 200 | 202 | 232 | 234 | 266 | 104 => {
                let (first, second, carry) = match code & 0x1ff {
                    8 | 40 => (!x, y, true),
                    10 | 266 => (x, y, false),
                    136 => (!x, y, self.ca),
                    138 => (x, y, self.ca),
                    200 => (!x, 0, self.ca),
                    202 => (x, 0, self.ca),
                    232 => (!x, u64::MAX, self.ca),
                    234 => (x, u64::MAX, self.ca),
                    _ => (!x, 0, true),
                };
                let (value, carry) = sum(first, second, carry);
                if !matches!(code & 0x1ff, 40 | 266 | 104) {
                    self.ca = carry;
                }
                if oe {
                    self.overflow(((first ^ value) & (second ^ value)) >> 63 != 0);
                }
                Some(value)
            }
            233 => {
                let wide = i128::from(x as i64) * i128::from(y as i64);
                if oe {
                    self.overflow(wide != i128::from(wide as i64));
                }
                Some(wide as u64)
            }
            235 => {
                let wide = i64::from(x as i32) * i64::from(y as i32);
                if oe {
                    self.overflow(wide != i64::from(wide as i32));
                }
                Some(wide as u64)
            }
            457 | 489 | 459 | 491 => {
                let value = match code & 0x1ff {
                    457 => x.checked_div(y),
                    489 => (x as i64).checked_div(y as i64).map(|q| q as u64),
                    459 => (x as u32).checked_div(y as u32).map(u64::from),
                    _ => (x as i32).checked_div(y as i32).map(|q| u64::from(q as u32)),
                };
                if oe {
                    self.overflow(value.is_none());
                }
                Some(value.unwrap_or(0))
            }
            // The high halves of a product have no overflow bit: theirs is part of the code.
            9 | 11 | 73 | 75 if code < 0x200 => Some(match code {
                9 => ((u128::from(x) * u128::from(y)) >> 64) as u64,
                73 => ((i128::from(x as i64) * i128::from(y as i64)) >> 64) as u64,
                11 => (u64::from(x as u32) * u64::from(y as u32)) >> 32,
                _ => ((i64::from(x as i32) * i64::from(y as i32)) >> 32) as u64,
            }),
            _ => None,
        };
        if let Some(value) = arithmetic {
            self.r[d] = value;
            if rc {
                self.record(value);
            }
            self.pc = next;
            return Ok(());
        }
        let s = self.r[d];
        match code {
            0 => {
                if w >> 21 & 1 != 0 {
                    self.compare(w >> 23 & 7, x as i64, y as i64);
                } else {
                    self.compare(w >> 23 & 7, x as i32, y as i32);
                }
            }
            32 => {
                if w >> 21 & 1 != 0 {
                    self.compare(w >> 23 & 7, x, y);
                } else {
                    self.compare(w >> 23 & 7, x as u32, y as u32);
                }
            }
            4 => {
                if Self::trap(d as u32, i64::from(x as i32), i64::from(y as i32)) {
                    return Err(Stop::Trap);
                }
            }
            68 => {
                if Self::trap(d as u32, x as i64, y as i64) {
                    return Err(Stop::Trap);
                }
            }
            19 => self.r[d] = u64::from(self.cr),
            144 => {
                let fields = w >> 12 & 0xff;
                for n in (0..8).filter(|n| fields >> (7 - n) & 1 != 0) {
                    self.field(n, s as u32 >> (28 - 4 * n) & 0xf);
                }
            }
            512 => {
                let bits = u32::from(self.so) << 3 | u32::from(self.ov) << 2 | u32::from(self.ca) << 1;
                self.field(w >> 23 & 7, bits);
                (self.so, self.ov, self.ca) = (false, false, false);
            }
            339 | 371 => {
                self.r[d] = match w >> 16 & 31 | (w >> 11 & 31) << 5 {
                    1 => self.xer(),
                    8 => self.lr,
                    9 => self.ctr,
                    256 => u64::from(self.vrsave),
                    268 => self.time,
                    269 => self.time >> 32,
                    _ => return Err(Stop::Unknown(w)),
                }
            }
            467 => match w >> 16 & 31 | (w >> 11 & 31) << 5 {
                1 => self.set_xer(s),
                8 => self.lr = s,
                9 => self.ctr = s,
                256 => self.vrsave = s as u32,
                _ => return Err(Stop::Unknown(w)),
            },
            // Logic, which puts its result in the register the others read.
            28 | 60 | 124 | 284 | 316 | 412 | 444 | 476 | 26 | 58 | 922 | 954 | 986 | 24 | 27 | 536 | 539 | 792 | 794 | 824 | 826 | 827 => {
                let value = match code {
                    28 => s & y,
                    60 => s & !y,
                    124 => !(s | y),
                    284 => !(s ^ y),
                    316 => s ^ y,
                    412 => s | !y,
                    444 => s | y,
                    476 => !(s & y),
                    26 => u64::from((s as u32).leading_zeros()),
                    58 => u64::from(s.leading_zeros()),
                    922 => i64::from(s as i16) as u64,
                    954 => i64::from(s as i8) as u64,
                    986 => i64::from(s as i32) as u64,
                    24 => {
                        if y & 0x20 != 0 {
                            0
                        } else {
                            u64::from((s as u32) << (y & 31))
                        }
                    }
                    536 => {
                        if y & 0x20 != 0 {
                            0
                        } else {
                            u64::from(s as u32 >> (y & 31))
                        }
                    }
                    27 => {
                        if y & 0x40 != 0 {
                            0
                        } else {
                            s << (y & 63)
                        }
                    }
                    539 => {
                        if y & 0x40 != 0 {
                            0
                        } else {
                            s >> (y & 63)
                        }
                    }
                    792 | 824 => {
                        let amount = if code == 824 { b as u64 } else { y & 0x3f };
                        let value = s as i32;
                        if amount > 31 {
                            self.ca = value < 0;
                            (value >> 31) as i64 as u64
                        } else {
                            self.ca = value < 0 && value as u32 & ((1u32 << amount) - 1) != 0;
                            i64::from(value >> amount) as u64
                        }
                    }
                    _ => {
                        let amount = if code == 794 { y & 0x7f } else { b as u64 | u64::from(w >> 1 & 1) << 5 };
                        let value = s as i64;
                        if amount > 63 {
                            self.ca = value < 0;
                            (value >> 63) as u64
                        } else {
                            self.ca = value < 0 && value as u64 & ((1u64 << amount) - 1) != 0;
                            (value >> amount) as u64
                        }
                    }
                };
                self.r[a] = value;
                if rc {
                    self.record(value);
                }
            }
            // Loads and stores by two registers; the odd ones of each pair write the address back.
            23 | 55 => self.r[d] = u64::from(load!(at, u32)),
            21 | 53 => self.r[d] = load!(at, u64),
            87 | 119 => self.r[d] = u64::from(load!(at, u8)),
            279 | 311 => self.r[d] = u64::from(load!(at, u16)),
            343 | 375 => self.r[d] = i64::from(load!(at, i16)) as u64,
            341 | 373 => self.r[d] = i64::from(load!(at, i32)) as u64,
            151 | 183 => store!(at, s as u32),
            149 | 181 => store!(at, s),
            215 | 247 => store!(at, s as u8),
            407 | 439 => store!(at, s as u16),
            534 => self.r[d] = u64::from(load!(at, u32).swap_bytes()),
            790 => self.r[d] = u64::from(load!(at, u16).swap_bytes()),
            662 => store!(at, (s as u32).swap_bytes()),
            918 => store!(at, (s as u16).swap_bytes()),
            535 | 567 => self.f[d] = f64::from(f32::from_bits(load!(at, u32))),
            599 | 631 => self.f[d] = f64::from_bits(load!(at, u64)),
            663 | 695 => store!(at, (self.f[d] as f32).to_bits()),
            727 | 759 => store!(at, self.f[d].to_bits()),
            983 => store!(at, self.f[d].to_bits() as u32),
            20 => {
                let value = load!(at, u32);
                (self.reserved, self.reserved_at, self.reserved_value) = (true, at as u32, u64::from(value));
                self.r[d] = u64::from(value);
            }
            84 => {
                let value = load!(at, u64);
                (self.reserved, self.reserved_at, self.reserved_value) = (true, at as u32, value);
                self.r[d] = value;
            }
            150 | 214 => {
                // The store happens if nothing was stored there since the reservation: here, if
                // what is there is still what was read.
                let now = if code == 150 { u64::from(load!(at, u32)) } else { load!(at, u64) };
                let held = self.reserved && (self.reserved_at, self.reserved_value) == (at as u32, now);
                self.reserved = false;
                if held && code == 150 {
                    store!(at, s as u32);
                } else if held {
                    store!(at, s);
                }
                self.field(0, u32::from(held) << 1 | u32::from(self.so));
            }
            533 | 597 => {
                // A string of bytes into registers, four to each, from the most significant.
                let (from, length) = if code == 597 { (base, if b == 0 { 32 } else { b }) } else { (at, usize::from(self.count)) };
                let mut register = d;
                for n in 0..length {
                    let byte = u64::from(load!(from.wrapping_add(n as u64), u8));
                    if n % 4 == 0 {
                        self.r[register] = 0;
                    }
                    self.r[register] |= byte << (24 - 8 * (n % 4));
                    if n % 4 == 3 {
                        register = (register + 1) % 32;
                    }
                }
            }
            661 | 725 => {
                let (to, length) = if code == 725 { (base, if b == 0 { 32 } else { b }) } else { (at, usize::from(self.count)) };
                for n in 0..length {
                    let register = (d + n / 4) % 32;
                    store!(to.wrapping_add(n as u64), (self.r[register] >> (24 - 8 * (n % 4))) as u8);
                }
            }
            1014 => {
                let at = at as u32 & !(LINE - 1);
                if !m.write(at, &[0; LINE as usize]) {
                    return Err(Stop::Fault(at));
                }
            }
            // The caches' and the order's hints, which change nothing here.
            54 | 86 | 246 | 278 | 470 | 598 | 854 | 982 | 342 | 374 | 822 => {}
            // The vector unit's loads and stores.
            6 | 38 => {
                let turn = at as u8 & 15;
                self.v[d] = std::array::from_fn(|n| if code == 6 { turn + n as u8 } else { 16 - turn + n as u8 });
            }
            7 | 39 | 71 | 103 | 359 => self.v[d] = load!(at & !15, u128).to_be_bytes(),
            231 | 487 => store!(at & !15, u128::from_be_bytes(self.v[d])),
            135 => store!(at, self.v[d][at as usize & 15]),
            167 => store!(at & !1, half(&self.v[d], (at as usize & 15) >> 1)),
            199 => store!(at & !3, word(&self.v[d], (at as usize & 15) >> 2)),
            519 | 775 | 551 | 807 => {
                // The bytes from the address to the end of its sixteen, at the register's start;
                // or those from the sixteen's start up to the address, at the register's end.
                let within = at as usize & 15;
                let mut value = [0; 16];
                if matches!(code, 519 | 775) {
                    for n in 0..16 - within {
                        value[n] = load!(at.wrapping_add(n as u64), u8);
                    }
                } else {
                    for n in 0..within {
                        value[16 - within + n] = load!(at.wrapping_sub(within as u64).wrapping_add(n as u64), u8);
                    }
                }
                self.v[d] = value;
            }
            647 | 903 | 679 | 935 => {
                let within = at as usize & 15;
                if matches!(code, 647 | 903) {
                    for n in 0..16 - within {
                        store!(at.wrapping_add(n as u64), self.v[d][n]);
                    }
                } else {
                    for n in 0..within {
                        store!(at.wrapping_sub(within as u64).wrapping_add(n as u64), self.v[d][16 - within + n]);
                    }
                }
            }
            _ => return Err(Stop::Unknown(w)),
        }
        // A load or a store that writes its address back.
        if matches!(code, 55 | 53 | 119 | 311 | 375 | 373 | 183 | 181 | 247 | 439 | 567 | 631 | 695 | 759) {
            self.r[a] = at;
        }
        self.pc = next;
        Ok(())
    }

    fn floating(&mut self, w: u32) -> Result<(), Stop> {
        let (d, a, b, c) = ((w >> 21 & 31) as usize, (w >> 16 & 31) as usize, (w >> 11 & 31) as usize, (w >> 6 & 31) as usize);
        let (x, y, z) = (self.f[a], self.f[b], self.f[c]);
        let single = w >> 26 == 59;
        let mode = self.fpscr & 3;
        // The arithmetic, by its five bits; a single's result is rounded to one.
        let value = match w >> 1 & 31 {
            18 => Some(float(x / y, &[x, y])),
            20 => Some(float(x - y, &[x, y])),
            21 => Some(float(x + y, &[x, y])),
            22 => Some(float(y.sqrt(), &[y])),
            24 if single => Some(float(1.0 / y, &[y])),
            25 => Some(float(x * z, &[x, z])),
            26 if !single => Some(float(1.0 / y.sqrt(), &[y])),
            23 if !single => Some(if x >= 0.0 { z } else { y }),
            28 => Some(float(x.mul_add(z, -y), &[x, y, z])),
            29 => Some(float(x.mul_add(z, y), &[x, y, z])),
            30 => Some(float(-x.mul_add(z, -y), &[x, y, z])),
            31 => Some(float(-x.mul_add(z, y), &[x, y, z])),
            _ => None,
        };
        if let Some(value) = value {
            // A negated number that is not one keeps its sign.
            let value = if matches!(w >> 1 & 31, 30 | 31) && (x.is_nan() || y.is_nan() || z.is_nan()) {
                float(f64::NAN, &[x, y, z])
            } else {
                value
            };
            self.f[d] = if single { f64::from(value as f32) } else { value };
        } else if single {
            return Err(Stop::Unknown(w));
        } else {
            match w >> 1 & 0x3ff {
                0 | 32 => {
                    let bits = if x.is_nan() || y.is_nan() {
                        1
                    } else if x < y {
                        8
                    } else if x > y {
                        4
                    } else {
                        2
                    };
                    self.field(w >> 23 & 7, bits);
                    self.fpscr = self.fpscr & !0xf000 | bits << 12;
                }
                12 => self.f[d] = f64::from(y as f32),
                14 => self.f[d] = f64::from_bits(whole(y, mode, 32) & 0xffff_ffff | 0xfff8_0000_0000_0000),
                15 => self.f[d] = f64::from_bits(whole(y, 1, 32) & 0xffff_ffff | 0xfff8_0000_0000_0000),
                814 => self.f[d] = f64::from_bits(whole(y, mode, 64)),
                815 => self.f[d] = f64::from_bits(whole(y, 1, 64)),
                846 => self.f[d] = y.to_bits() as i64 as f64,
                40 => self.f[d] = -y,
                72 => self.f[d] = y,
                136 => self.f[d] = -y.abs(),
                264 => self.f[d] = y.abs(),
                583 => self.f[d] = f64::from_bits(u64::from(self.fpscr)),
                711 => {
                    let fields = w >> 17 & 0xff;
                    let from = y.to_bits() as u32;
                    for n in (0..8).filter(|n| fields >> (7 - n) & 1 != 0) {
                        let shift = 28 - 4 * n;
                        self.fpscr = self.fpscr & !(0xf << shift) | from & 0xf << shift;
                    }
                }
                134 => {
                    let shift = 28 - 4 * (w >> 23 & 7);
                    self.fpscr = self.fpscr & !(0xf << shift) | (w >> 12 & 0xf) << shift;
                }
                38 => self.fpscr |= 1 << (31 - d),
                70 => self.fpscr &= !(1 << (31 - d)),
                64 => {
                    let shift = 28 - 4 * (w >> 18 & 7);
                    self.field(w >> 23 & 7, self.fpscr >> shift & 0xf);
                }
                _ => return Err(Stop::Unknown(w)),
            }
        }
        if w & 1 != 0 {
            self.field(1, self.fpscr >> 28);
        }
        self.pc = self.pc.wrapping_add(4);
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn vector(&mut self, _m: &mut Memory, w: u32) -> Result<(), Stop> {
        let (d, a, b, c) = ((w >> 21 & 31) as usize, (w >> 16 & 31) as usize, (w >> 11 & 31) as usize, (w >> 6 & 31) as usize);
        let (first, second, third) = (self.v[a], self.v[b], self.v[c]);
        let (x, y, z) = (&first, &second, &third);
        let immediate = w >> 16 & 31;
        let signed = i64::from(immediate as i32) << 59 >> 59;
        let over = Cell::new(false);
        // A value kept within its limits, which says so.
        let keep = |value: i64, low: i64, high: i64| -> i64 {
            if value < low || value > high {
                over.set(true);
            }
            value.clamp(low, high)
        };
        let (i8s, u8s) = ((-128, 127), (0, 255));
        let (i16s, u16s) = ((-0x8000, 0x7fff), (0, 0xffff));
        let (i32s, u32s) = ((i64::from(i32::MIN), i64::from(i32::MAX)), (0, i64::from(u32::MAX)));
        let fp = |v: &Vector, n: usize| f32::from_bits(word(v, n));
        let scale = f64::from(1u32 << immediate);
        // A comparison's result, which the first bit of the code has recorded in the sixth field.
        let mut compared = None;
        let truth = |yes: bool| if yes { u32::MAX } else { 0 };
        let vscr = self.vscr;
        let value: Vector = match w & 0x3f {
            32 => of_halves(|n| keep(((sh(half(x, n)) * sh(half(y, n))) >> 15) + sh(half(z, n)), i16s.0, i16s.1) as u16),
            33 => of_halves(|n| keep(((sh(half(x, n)) * sh(half(y, n)) + 0x4000) >> 15) + sh(half(z, n)), i16s.0, i16s.1) as u16),
            34 => of_halves(|n| half(x, n).wrapping_mul(half(y, n)).wrapping_add(half(z, n))),
            36 => of_words(|n| (0..4).fold(word(z, n), |all, k| all.wrapping_add(u32::from(x[4 * n + k]) * u32::from(y[4 * n + k])))),
            37 => of_words(|n| (0..4).fold(word(z, n), |all, k| all.wrapping_add((sb(x[4 * n + k]) * i64::from(y[4 * n + k])) as u32))),
            38 => of_words(|n| {
                (0..2).fold(word(z, n), |all, k| all.wrapping_add(u32::from(half(x, 2 * n + k)) * u32::from(half(y, 2 * n + k))))
            }),
            39 => of_words(|n| {
                let all = (0..2).fold(i64::from(word(z, n)), |all, k| all + i64::from(half(x, 2 * n + k)) * i64::from(half(y, 2 * n + k)));
                keep(all, u32s.0, u32s.1) as u32
            }),
            40 => {
                of_words(|n| (0..2).fold(word(z, n), |all, k| all.wrapping_add((sh(half(x, 2 * n + k)) * sh(half(y, 2 * n + k))) as u32)))
            }
            41 => of_words(|n| {
                let all = (0..2).fold(sw(word(z, n)), |all, k| all + sh(half(x, 2 * n + k)) * sh(half(y, 2 * n + k)));
                keep(all, i32s.0, i32s.1) as u32
            }),
            42 => std::array::from_fn(|n| x[n] & !z[n] | y[n] & z[n]),
            43 => std::array::from_fn(|n| {
                let from = usize::from(z[n] & 31);
                if from < 16 { x[from] } else { y[from - 16] }
            }),
            44 => std::array::from_fn(|n| {
                let from = n + (w >> 6 & 15) as usize;
                if from < 16 { x[from] } else { y[from - 16] }
            }),
            46 => of_words(|n| single(fp(x, n).mul_add(fp(z, n), fp(y, n)), &[fp(x, n), fp(y, n), fp(z, n)]).to_bits()),
            47 => of_words(|n| single(-fp(x, n).mul_add(fp(z, n), -fp(y, n)), &[fp(x, n), fp(y, n), fp(z, n)]).to_bits()),
            _ => {
                match w & 0x7ff {
                    0 => bytes(x, y, u8::wrapping_add),
                    64 => halves(x, y, u16::wrapping_add),
                    128 => words(x, y, u32::wrapping_add),
                    384 => words(x, y, |p, q| u32::from(p.checked_add(q).is_none())),
                    512 => bytes(x, y, |p, q| keep(i64::from(p) + i64::from(q), u8s.0, u8s.1) as u8),
                    576 => halves(x, y, |p, q| keep(i64::from(p) + i64::from(q), u16s.0, u16s.1) as u16),
                    640 => words(x, y, |p, q| keep(i64::from(p) + i64::from(q), u32s.0, u32s.1) as u32),
                    768 => bytes(x, y, |p, q| keep(sb(p) + sb(q), i8s.0, i8s.1) as u8),
                    832 => halves(x, y, |p, q| keep(sh(p) + sh(q), i16s.0, i16s.1) as u16),
                    896 => words(x, y, |p, q| keep(sw(p) + sw(q), i32s.0, i32s.1) as u32),
                    1024 => bytes(x, y, u8::wrapping_sub),
                    1088 => halves(x, y, u16::wrapping_sub),
                    1152 => words(x, y, u32::wrapping_sub),
                    1408 => words(x, y, |p, q| u32::from(p >= q)),
                    1536 => bytes(x, y, |p, q| keep(i64::from(p) - i64::from(q), u8s.0, u8s.1) as u8),
                    1600 => halves(x, y, |p, q| keep(i64::from(p) - i64::from(q), u16s.0, u16s.1) as u16),
                    1664 => words(x, y, |p, q| keep(i64::from(p) - i64::from(q), u32s.0, u32s.1) as u32),
                    1792 => bytes(x, y, |p, q| keep(sb(p) - sb(q), i8s.0, i8s.1) as u8),
                    1856 => halves(x, y, |p, q| keep(sh(p) - sh(q), i16s.0, i16s.1) as u16),
                    1920 => words(x, y, |p, q| keep(sw(p) - sw(q), i32s.0, i32s.1) as u32),
                    2 => bytes(x, y, u8::max),
                    66 => halves(x, y, u16::max),
                    130 => words(x, y, u32::max),
                    258 => bytes(x, y, |p, q| (p as i8).max(q as i8) as u8),
                    322 => halves(x, y, |p, q| (p as i16).max(q as i16) as u16),
                    386 => words(x, y, |p, q| (p as i32).max(q as i32) as u32),
                    514 => bytes(x, y, u8::min),
                    578 => halves(x, y, u16::min),
                    642 => words(x, y, u32::min),
                    770 => bytes(x, y, |p, q| (p as i8).min(q as i8) as u8),
                    834 => halves(x, y, |p, q| (p as i16).min(q as i16) as u16),
                    898 => words(x, y, |p, q| (p as i32).min(q as i32) as u32),
                    1026 => bytes(x, y, |p, q| ((u16::from(p) + u16::from(q) + 1) >> 1) as u8),
                    1090 => halves(x, y, |p, q| ((u32::from(p) + u32::from(q) + 1) >> 1) as u16),
                    1154 => words(x, y, |p, q| ((u64::from(p) + u64::from(q) + 1) >> 1) as u32),
                    1282 => bytes(x, y, |p, q| ((sb(p) + sb(q) + 1) >> 1) as u8),
                    1346 => halves(x, y, |p, q| ((sh(p) + sh(q) + 1) >> 1) as u16),
                    1410 => words(x, y, |p, q| ((sw(p) + sw(q) + 1) >> 1) as u32),
                    4 => bytes(x, y, |p, q| p.rotate_left(u32::from(q & 7))),
                    68 => halves(x, y, |p, q| p.rotate_left(u32::from(q & 15))),
                    132 => words(x, y, |p, q| p.rotate_left(q & 31)),
                    260 => bytes(x, y, |p, q| p << (q & 7)),
                    324 => halves(x, y, |p, q| p << (q & 15)),
                    388 => words(x, y, |p, q| p << (q & 31)),
                    516 => bytes(x, y, |p, q| p >> (q & 7)),
                    580 => halves(x, y, |p, q| p >> (q & 15)),
                    644 => words(x, y, |p, q| p >> (q & 31)),
                    772 => bytes(x, y, |p, q| (p as i8 >> (q & 7)) as u8),
                    836 => halves(x, y, |p, q| (p as i16 >> (q & 15)) as u16),
                    900 => words(x, y, |p, q| (p as i32 >> (q & 31)) as u32),
                    452 => (u128::from_be_bytes(*x) << (y[15] & 7)).to_be_bytes(),
                    708 => (u128::from_be_bytes(*x) >> (y[15] & 7)).to_be_bytes(),
                    1036 => (u128::from_be_bytes(*x) << (8 * u32::from(y[15] >> 3 & 15))).to_be_bytes(),
                    1100 => (u128::from_be_bytes(*x) >> (8 * u32::from(y[15] >> 3 & 15))).to_be_bytes(),
                    1028 => bytes(x, y, |p, q| p & q),
                    1092 => bytes(x, y, |p, q| p & !q),
                    1156 => bytes(x, y, |p, q| p | q),
                    1220 => bytes(x, y, |p, q| p ^ q),
                    1284 => bytes(x, y, |p, q| !(p | q)),
                    1540 => of_words(|n| if n == 3 { vscr } else { 0 }),
                    1604 => {
                        self.vscr = word(y, 3) & 0x0001_0001;
                        self.pc = self.pc.wrapping_add(4);
                        return Ok(());
                    }
                    8 => of_halves(|n| u16::from(x[2 * n + 1]) * u16::from(y[2 * n + 1])),
                    520 => of_halves(|n| u16::from(x[2 * n]) * u16::from(y[2 * n])),
                    264 => of_halves(|n| (sb(x[2 * n + 1]) * sb(y[2 * n + 1])) as u16),
                    776 => of_halves(|n| (sb(x[2 * n]) * sb(y[2 * n])) as u16),
                    72 => of_words(|n| u32::from(half(x, 2 * n + 1)) * u32::from(half(y, 2 * n + 1))),
                    584 => of_words(|n| u32::from(half(x, 2 * n)) * u32::from(half(y, 2 * n))),
                    328 => of_words(|n| (sh(half(x, 2 * n + 1)) * sh(half(y, 2 * n + 1))) as u32),
                    840 => of_words(|n| (sh(half(x, 2 * n)) * sh(half(y, 2 * n))) as u32),
                    1544 => of_words(|n| {
                        keep((0..4).fold(i64::from(word(y, n)), |all, k| all + i64::from(x[4 * n + k])), u32s.0, u32s.1) as u32
                    }),
                    1800 => of_words(|n| keep((0..4).fold(sw(word(y, n)), |all, k| all + sb(x[4 * n + k])), i32s.0, i32s.1) as u32),
                    1608 => of_words(|n| keep(sw(word(y, n)) + sh(half(x, 2 * n)) + sh(half(x, 2 * n + 1)), i32s.0, i32s.1) as u32),
                    1672 => of_words(|n| {
                        if n % 2 == 1 { keep(sw(word(x, n - 1)) + sw(word(x, n)) + sw(word(y, n)), i32s.0, i32s.1) as u32 } else { 0 }
                    }),
                    1928 => of_words(|n| {
                        if n == 3 { keep((0..4).fold(sw(word(y, 3)), |all, k| all + sw(word(x, k))), i32s.0, i32s.1) as u32 } else { 0 }
                    }),
                    10 => floats(x, y, |p, q| p + q),
                    74 => floats(x, y, |p, q| p - q),
                    1034 => floats(x, y, |p, q| if p > q || (p == q && q.is_sign_negative()) { p } else { q }),
                    1098 => floats(x, y, |p, q| if p < q || (p == q && p.is_sign_negative()) { p } else { q }),
                    266 => floats(y, y, |p, _| 1.0 / p),
                    330 => floats(y, y, |p, _| 1.0 / p.sqrt()),
                    394 => floats(y, y, |p, _| p.exp2()),
                    458 => floats(y, y, |p, _| p.log2()),
                    522 => floats(y, y, |p, _| p.round_ties_even()),
                    586 => floats(y, y, |p, _| p.trunc()),
                    650 => floats(y, y, |p, _| p.ceil()),
                    714 => floats(y, y, |p, _| p.floor()),
                    778 => of_words(|n| ((f64::from(word(y, n)) / scale) as f32).to_bits()),
                    842 => of_words(|n| ((f64::from(word(y, n) as i32) / scale) as f32).to_bits()),
                    906 => of_words(|n| {
                        let scaled = f64::from(fp(y, n)) * scale;
                        if scaled.is_nan() { 0 } else { keep(scaled.clamp(-1.0, 4.3e9) as i64, u32s.0, u32s.1) as u32 }
                    }),
                    970 => of_words(|n| {
                        let scaled = f64::from(fp(y, n)) * scale;
                        if scaled.is_nan() { 0 } else { keep(scaled.clamp(-2.2e9, 2.2e9) as i64, i32s.0, i32s.1) as u32 }
                    }),
                    12 => std::array::from_fn(|n| if n % 2 == 0 { x[n / 2] } else { y[n / 2] }),
                    268 => std::array::from_fn(|n| if n % 2 == 0 { x[8 + n / 2] } else { y[8 + n / 2] }),
                    76 => of_halves(|n| if n % 2 == 0 { half(x, n / 2) } else { half(y, n / 2) }),
                    332 => of_halves(|n| if n % 2 == 0 { half(x, 4 + n / 2) } else { half(y, 4 + n / 2) }),
                    140 => of_words(|n| if n % 2 == 0 { word(x, n / 2) } else { word(y, n / 2) }),
                    396 => of_words(|n| if n % 2 == 0 { word(x, 2 + n / 2) } else { word(y, 2 + n / 2) }),
                    524 => [y[(immediate & 15) as usize]; 16],
                    588 => of_halves(|_| half(y, (immediate & 7) as usize)),
                    652 => of_words(|_| word(y, (immediate & 3) as usize)),
                    780 => [signed as u8; 16],
                    844 => of_halves(|_| signed as u16),
                    908 => of_words(|_| signed as u32),
                    14 => std::array::from_fn(|n| if n < 8 { half(x, n) as u8 } else { half(y, n - 8) as u8 }),
                    78 => of_halves(|n| if n < 4 { word(x, n) as u16 } else { word(y, n - 4) as u16 }),
                    142 => std::array::from_fn(|n| keep(i64::from(if n < 8 { half(x, n) } else { half(y, n - 8) }), u8s.0, u8s.1) as u8),
                    206 => of_halves(|n| keep(i64::from(if n < 4 { word(x, n) } else { word(y, n - 4) }), u16s.0, u16s.1) as u16),
                    270 => std::array::from_fn(|n| keep(sh(if n < 8 { half(x, n) } else { half(y, n - 8) }), u8s.0, u8s.1) as u8),
                    334 => of_halves(|n| keep(sw(if n < 4 { word(x, n) } else { word(y, n - 4) }), u16s.0, u16s.1) as u16),
                    398 => std::array::from_fn(|n| keep(sh(if n < 8 { half(x, n) } else { half(y, n - 8) }), i8s.0, i8s.1) as u8),
                    462 => of_halves(|n| keep(sw(if n < 4 { word(x, n) } else { word(y, n - 4) }), i16s.0, i16s.1) as u16),
                    526 => of_halves(|n| sb(y[n]) as u16),
                    654 => of_halves(|n| sb(y[8 + n]) as u16),
                    590 => of_words(|n| sh(half(y, n)) as u32),
                    718 => of_words(|n| sh(half(y, 4 + n)) as u32),
                    782 => of_halves(|n| {
                        let pixel = if n < 4 { word(x, n) } else { word(y, n - 4) };
                        (pixel >> 9 & 0x8000 | pixel >> 9 & 0x7c00 | pixel >> 6 & 0x3e0 | pixel >> 3 & 0x1f) as u16
                    }),
                    846 | 974 => of_words(|n| {
                        let pixel = u32::from(half(y, if w & 0x7ff == 846 { n } else { 4 + n }));
                        (if pixel & 0x8000 != 0 { 0xff00_0000 } else { 0 }) | (pixel >> 10 & 31) << 16 | (pixel >> 5 & 31) << 8 | pixel & 31
                    }),
                    code => {
                        let result = match code & 0x3ff {
                            6 => bytes(x, y, |p, q| truth(p == q) as u8),
                            70 => halves(x, y, |p, q| truth(p == q) as u16),
                            134 => words(x, y, |p, q| truth(p == q)),
                            198 => of_words(|n| truth(fp(x, n) == fp(y, n))),
                            454 => of_words(|n| truth(fp(x, n) >= fp(y, n))),
                            518 => bytes(x, y, |p, q| truth(p > q) as u8),
                            582 => halves(x, y, |p, q| truth(p > q) as u16),
                            646 => words(x, y, |p, q| truth(p > q)),
                            710 => of_words(|n| truth(fp(x, n) > fp(y, n))),
                            774 => bytes(x, y, |p, q| truth(p as i8 > q as i8) as u8),
                            838 => halves(x, y, |p, q| truth(p as i16 > q as i16) as u16),
                            902 => words(x, y, |p, q| truth(p as i32 > q as i32)),
                            966 => of_words(|n| {
                                let (p, q) = (fp(x, n), fp(y, n));
                                u32::from(!(p <= q)) << 31 | u32::from(!(p >= -q)) << 30
                            }),
                            _ => return Err(Stop::Unknown(w)),
                        };
                        if code & 0x400 != 0 {
                            let (all, none) = (result.iter().all(|&byte| byte == 0xff), result.iter().all(|&byte| byte == 0));
                            // Within the bounds is all that the bounds' comparison says.
                            compared =
                                Some(if code & 0x3ff == 966 { u32::from(none) << 1 } else { u32::from(all) << 3 | u32::from(none) << 1 });
                        }
                        result
                    }
                }
            }
        };
        self.v[d] = value;
        if over.get() {
            self.vscr |= 1;
        }
        if let Some(bits) = compared {
            self.field(6, bits);
        }
        self.pc = self.pc.wrapping_add(4);
        Ok(())
    }
}

/// What the comparison with a reference processor (`tests/ps3_ppu.rs`) cannot say: how a run
/// stops, and what this processor does that the reference's does not.
#[cfg(test)]
mod tests {
    use super::*;

    const CODE: u32 = 0x1_0000;
    const DATA: u32 = 0x2_0000;

    /// An instruction of the extended group, by its registers and its number.
    fn x(d: u32, a: u32, b: u32, code: u32) -> u32 {
        31 << 26 | d << 21 | a << 16 | b << 11 | code << 1
    }

    /// A processor with `words` as its program and the bytes 0 to 255 as its data.
    fn with(words: &[u32]) -> (Ppu, Memory) {
        let mut memory = Memory::new();
        memory.map(CODE, 0x1000);
        memory.map(DATA, 0x1000);
        for (n, word) in words.iter().enumerate() {
            memory.set_u32(CODE + 4 * n as u32, *word).unwrap();
        }
        let bytes: Vec<u8> = (0..=255).collect();
        assert!(memory.write(DATA, &bytes));
        let mut ppu = Ppu::new();
        ppu.pc = CODE;
        (ppu, memory)
    }

    #[test]
    fn a_run_stops_at_a_call_a_trap_and_what_it_cannot_do() {
        // li r3, 7; sc; twi 31, r0, 0
        let (mut ppu, mut memory) = with(&[0x3860_0007, 0x4400_0002, 0x0fe0_0000]);
        assert_eq!(ppu.run(&mut memory, 1), Stop::Budget);
        assert_eq!(ppu.run(&mut memory, 100), Stop::Call);
        assert_eq!((ppu.r[3], ppu.pc, ppu.steps), (7, CODE + 8, 2), "past the call");
        assert_eq!(ppu.run(&mut memory, 100), Stop::Trap);
        assert_eq!(ppu.pc, CODE + 8, "at the trap");
        // lwz r4, 0(r5) of an address that is not mapped; a word that is no instruction.
        let (mut ppu, mut memory) = with(&[0x8085_0000, 0]);
        ppu.r[5] = 0x7000_0000;
        assert_eq!(ppu.run(&mut memory, 100), Stop::Fault(0x7000_0000));
        assert_eq!(ppu.pc, CODE);
        ppu.r[5] = u64::from(DATA);
        assert_eq!(ppu.run(&mut memory, 100), Stop::Unknown(0));
        assert_eq!((ppu.r[4], ppu.pc), (0x0001_0203, CODE + 4));
        ppu.pc = 0x5000_0000;
        assert_eq!(ppu.run(&mut memory, 100), Stop::Fault(0x5000_0000), "code that is not mapped");
    }

    #[test]
    fn a_line_of_the_cache_is_cleared_whole() {
        let (mut ppu, mut memory) = with(&[x(0, 0, 4, 1014)]);
        ppu.r[4] = u64::from(DATA) + 0x9c;
        assert_eq!(ppu.run(&mut memory, 1), Stop::Budget);
        let mut after = [0; 256];
        assert!(memory.read(DATA, &mut after));
        assert!(after[..0x80].iter().enumerate().all(|(n, &byte)| usize::from(byte) == n), "the line before is kept");
        assert_eq!(after[0x80..], [0; 0x80]);
    }

    #[test]
    fn a_vector_loads_and_stores_the_part_on_either_side_of_an_address() {
        // lvlx v1, r0, r4; lvrx v2, r0, r4; stvlx v3, r0, r5; stvrx v3, r0, r5
        let (mut ppu, mut memory) = with(&[x(1, 0, 4, 519), x(2, 0, 4, 551), x(3, 0, 5, 647), x(3, 0, 5, 679)]);
        ppu.r[4] = u64::from(DATA) + 0x25;
        ppu.r[5] = u64::from(DATA) + 0x4b;
        ppu.v[3] = std::array::from_fn(|n| 0xa0 + n as u8);
        assert_eq!(ppu.run(&mut memory, 2), Stop::Budget);
        assert_eq!(ppu.v[1], [0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e, 0x2f, 0, 0, 0, 0, 0]);
        assert_eq!(ppu.v[2], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x20, 0x21, 0x22, 0x23, 0x24]);
        assert_eq!(ppu.run(&mut memory, 1), Stop::Budget);
        let mut after = [0; 32];
        assert!(memory.read(DATA + 0x40, &mut after));
        assert_eq!(after[..16], [0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4]);
        assert_eq!(after[16], 0x50, "to the end of its sixteen and no further");
        assert_eq!(ppu.run(&mut memory, 1), Stop::Budget);
        assert!(memory.read(DATA + 0x40, &mut after));
        assert_eq!(after[..11], [0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf]);
        assert_eq!(after[11], 0xa0);
    }

    #[test]
    fn a_string_of_bytes_the_time_and_the_exception_bits_move() {
        // lswi r7, r4, 6; stswi r7, r6, 5; mftb r9; mcrxr cr7
        let (mut ppu, mut memory) = with(&[x(7, 4, 6, 597), x(7, 6, 5, 725), x(9, 12, 8, 371), x(28, 0, 0, 512)]);
        ppu.r[4] = u64::from(DATA) + 0x10;
        ppu.r[6] = u64::from(DATA) + 0x81;
        ppu.time = 0x1234_5678_9abc;
        ppu.set_xer(0xa000_0000);
        assert_eq!(ppu.run(&mut memory, 4), Stop::Budget);
        assert_eq!((ppu.r[7], ppu.r[8]), (0x1011_1213, 0x1415_0000), "four bytes to a register, from its top");
        let mut after = [0; 8];
        assert!(memory.read(DATA + 0x80, &mut after));
        assert_eq!(after, [0x80, 0x10, 0x11, 0x12, 0x13, 0x14, 0x86, 0x87]);
        assert_eq!(ppu.r[9], 0x1234_5678_9abc);
        assert_eq!((ppu.cr & 0xf, ppu.xer()), (0xa, 0));
    }
}
