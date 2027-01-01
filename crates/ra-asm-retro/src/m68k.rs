//! The 68000: its statements and its interpreter, both from one decoding of an instruction.
//!
//! The numbers of the registers are fields of an instruction like its other numbers, so `D3w` is
//! one statement for all eight. A register is 32 bits wide, `D3w` and `D3b` are its low parts, and
//! the memory is `M8`, `M16` and `M32` of an address.

use std::sync::LazyLock;

use crate::code::isa::{Flow, Hole, Insn, Isa, Put, Table, key, put};

const X: u16 = 0x10;
const N: u16 = 8;
const Z: u16 = 4;
const V: u16 = 2;
const C: u16 = 1;
const ALL: u16 = 0x1f;
const NZVC: u16 = 0x0f;

/// Where an operand is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ea {
    No,
    D(u8),
    A(u8),
    Ind(u8),
    Post(u8),
    Pre(u8),
    Disp(u8, i16),
    /// With the word that says the register that is added.
    Index(u8, u16),
    AbsW(i16),
    AbsL(u32),
    /// An address that the instruction has as a distance from itself.
    Pc(u32),
    PcIndex(u32, u16),
    Imm(u32),
    /// A number from 1 to 8 in the instruction's first word.
    Quick(u32),
}

const DATA: u8 = 1;
const MEM: u8 = 2;
const CTRL: u8 = 4;
const ALT: u8 = 8;

impl Ea {
    fn has(self, need: u8) -> bool {
        let class = match self {
            Self::D(_) => DATA | ALT,
            Self::A(_) => ALT,
            Self::Ind(_) | Self::Disp(..) | Self::Index(..) | Self::AbsW(_) | Self::AbsL(_) => DATA | MEM | CTRL | ALT,
            Self::Post(_) | Self::Pre(_) => DATA | MEM | ALT,
            Self::Pc(_) | Self::PcIndex(..) => DATA | MEM | CTRL,
            Self::Imm(_) => DATA,
            Self::No | Self::Quick(_) => 0,
        };
        class & need == need
    }

    fn steps(self) -> bool {
        matches!(self, Self::Post(_) | Self::Pre(_))
    }

    fn of_address(self) -> bool {
        matches!(self, Self::A(_) | Self::Ind(_) | Self::Post(_) | Self::Pre(_) | Self::Disp(..) | Self::Index(..) | Self::PcIndex(..))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    Move,
    Movea,
    Moveq,
    Add,
    Sub,
    Adda,
    Suba,
    Addx,
    Subx,
    And,
    Or,
    Eor,
    Cmp,
    Cmpa,
    Tst,
    Clr,
    Neg,
    Negx,
    Not,
    Ext,
    Swap,
    Shift,
    Bit,
    Movep,
    Branch,
    Bsr,
    Dbcc,
    Scc,
    Jmp,
    Jsr,
    Lea,
    Pea,
    Rts,
    Rte,
    Rtr,
    Trap,
    Trapv,
    Chk,
    Illegal,
    Link,
    Unlk,
    Exg,
    Save,
    Load,
    Mulu,
    Muls,
    Divu,
    Divs,
    Abcd,
    Sbcd,
    Nbcd,
    Tas,
    ToCcr,
    ToSr,
    FromSr,
    CcrOp,
    SrOp,
    Usp,
    Reset,
    Nop,
    Stop,
}

/// An instruction, decoded.
#[derive(Clone, Copy)]
struct Ins {
    what: What,
    /// The bytes of its operands: 1, 2 or 4.
    size: u8,
    src: Ea,
    dst: Ea,
    /// Where the further words of the operands are.
    src_at: usize,
    dst_at: usize,
    /// The fields the operands' registers are in.
    src_put: Put,
    dst_put: Put,
    len: usize,
    /// The condition, the kind, the list of registers: what the instruction has besides.
    n: u32,
    to: u32,
    /// It has bits that the processor does not look at: it runs, and no statement says them.
    loose: bool,
}

fn r0(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at + 1] = bytes[at + 1] & !7 | value as u8 & 7;
    value < 8
}

fn r9(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at] = bytes[at] & !0x0e | (value as u8 & 7) << 1;
    value < 8
}

/// The register that is added to an address.
fn rx(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at] = bytes[at] & !0x70 | (value as u8 & 7) << 4;
    value < 8
}

fn quick(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at] = bytes[at] & !0x0e | (value as u8 & 7) << 1;
    (1..=8).contains(&value)
}

/// A byte that stands for 32 bits with its sign.
fn signed8(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at + 1] = value as u8;
    value as u8 as i8 as u32 == value
}

fn signed16(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
    put::be16(value & 0xffff, bytes, at, here) && value as u16 as i16 as u32 == value
}

/// The low byte of a word.
fn low8(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at + 1] = value as u8;
    value < 0x100
}

fn plus8(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at + 1] = value as u8;
    value < 0x80
}

fn minus8(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at + 1] = value.wrapping_neg() as u8;
    (1..=0x80).contains(&value)
}

fn plus16(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
    put::be16(value & 0xffff, bytes, at, here) && value < 0x8000
}

fn minus16(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
    put::be16(value.wrapping_neg() & 0xffff, bytes, at, here) && (1..=0x8000).contains(&value)
}

/// An address as a signed byte from the word the byte is in.
fn near8(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
    let away = value.wrapping_sub(here.wrapping_add(at as u32)) as i32;
    bytes[at + 1] = away as u8;
    i8::try_from(away).is_ok()
}

/// The same in the first word, from its end; nothing and -1 there mean a longer instruction.
fn branch8(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
    let away = value.wrapping_sub(here.wrapping_add(2)) as i32;
    bytes[at + 1] = away as u8;
    i8::try_from(away).is_ok() && away != 0 && away != -1
}

fn nibble(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at + 1] = bytes[at + 1] & 0xf0 | value as u8 & 15;
    value < 16
}

/// An operand by its mode and register, with its further words.
///
/// `loose` is set where a word has bits that the processor does not look at and that are not
/// nothing: the instruction runs, and no statement is the same bytes again.
fn operand(
    mode: u16,
    reg: u16,
    size: u8,
    here: u32,
    len: &mut usize,
    word: &mut dyn FnMut(usize) -> Option<u16>,
    loose: &mut bool,
) -> Option<(Ea, usize)> {
    let (r, at) = (reg as u8, *len);
    let mut index = |x: u16| {
        *loose |= x & 0x700 != 0;
        x & !0x700
    };
    let mut next = |len: &mut usize| {
        *len += 2;
        word(*len - 2)
    };
    let from = here.wrapping_add(at as u32);
    let ea = match mode {
        0 => Ea::D(r),
        1 => Ea::A(r),
        2 => Ea::Ind(r),
        3 => Ea::Post(r),
        4 => Ea::Pre(r),
        5 => Ea::Disp(r, next(len)? as i16),
        6 => Ea::Index(r, index(next(len)?)),
        _ => match reg {
            0 => Ea::AbsW(next(len)? as i16),
            1 => Ea::AbsL(u32::from(next(len)?) << 16 | u32::from(next(len)?)),
            2 => Ea::Pc(from.wrapping_add(next(len)? as i16 as u32)),
            3 => {
                let x = index(next(len)?);
                Ea::PcIndex(from.wrapping_add(x as i8 as u32), x)
            }
            4 if size == 4 => Ea::Imm(u32::from(next(len)?) << 16 | u32::from(next(len)?)),
            4 if size == 2 => Ea::Imm(next(len)?.into()),
            4 => {
                let byte = next(len)?;
                *loose |= byte >> 8 != 0;
                Ea::Imm(u32::from(byte & 0xff))
            }
            _ => return None,
        },
    };
    Some((ea, at))
}

fn decode(op: u16, here: u32, word: &mut dyn FnMut(usize) -> Option<u16>) -> Option<Ins> {
    let (mode, reg, top) = (op >> 3 & 7, op & 7, op >> 9 & 7);
    let (r, t) = (reg as u8, top as u8);
    let sized = [1u8, 2, 4, 0][usize::from(op >> 6 & 3)];
    let high = op & 0x100 != 0;
    let (mut len, mut loose) = (2, false);
    let mut i = Ins {
        what: What::Nop,
        size: 0,
        src: Ea::No,
        dst: Ea::No,
        src_at: 0,
        dst_at: 0,
        src_put: r0,
        dst_put: r0,
        len: 2,
        n: 0,
        to: 0,
        loose: false,
    };
    // One operand by the low bits, which has to be of a class.
    macro_rules! ea {
        ($size:expr, $class:expr) => {{
            let (ea, at) = operand(mode, reg, $size, here, &mut len, word, &mut loose)?;
            if !ea.has($class) || $size == 1 && matches!(ea, Ea::A(_)) {
                return None;
            }
            (ea, at)
        }};
    }
    // The two forms of most arithmetic: into a data register, or from one into memory.
    macro_rules! two {
        ($what:expr, $class:expr) => {{
            (i.what, i.size) = ($what, sized);
            if high {
                (i.dst, i.dst_at) = ea!(sized, MEM | ALT);
                (i.src, i.src_put) = (Ea::D(t), r9);
            } else {
                (i.src, i.src_at) = ea!(sized, $class);
                (i.dst, i.dst_put) = (Ea::D(t), r9);
            }
        }};
    }
    match op >> 12 {
        0 if high && mode == 1 => {
            let away = word(2)?;
            len = 4;
            (i.what, i.n, i.size) = (What::Movep, u32::from(op >> 6 & 3), if op & 0x40 != 0 { 4 } else { 2 });
            (i.src, i.src_at) = (Ea::Disp(r, away as i16), 2);
            (i.dst, i.dst_put) = (Ea::D(t), r9);
        }
        0 if high || top == 4 => {
            let kind = op >> 6 & 3;
            if high {
                (i.src, i.src_put) = (Ea::D(t), r9);
            } else {
                let bit = word(2)?;
                loose |= bit >> 8 != 0;
                (i.src, i.src_at) = (Ea::Imm(u32::from(bit & 0xff)), 2);
                len = 4;
            }
            (i.dst, i.dst_at) = ea!(1, if kind == 0 { DATA } else { DATA | ALT });
            if matches!(i.dst, Ea::Imm(_)) {
                return None;
            }
            (i.what, i.n, i.size) = (What::Bit, kind.into(), if matches!(i.dst, Ea::D(_)) { 4 } else { 1 });
        }
        0 => {
            if sized == 0 || top == 7 {
                return None;
            }
            (i.src, i.src_at) = operand(7, 4, sized, here, &mut len, word, &mut loose)?;
            (i.size, i.n) = (sized, top.into());
            if op & 0x3f == 0x3c {
                if !matches!(top, 0 | 1 | 5) || sized == 4 {
                    return None;
                }
                i.what = if sized == 1 { What::CcrOp } else { What::SrOp };
            } else {
                (i.dst, i.dst_at) = ea!(sized, DATA | ALT);
                i.what = [What::Or, What::And, What::Sub, What::Add, What::Nop, What::Eor, What::Cmp][usize::from(top)];
            }
        }
        1..=3 => {
            let size = [0, 1, 4, 2][usize::from(op >> 12)];
            (i.src, i.src_at) = ea!(size, 0);
            (i.size, i.dst_put) = (size, r9);
            if op >> 6 & 7 == 1 {
                if size == 1 {
                    return None;
                }
                (i.what, i.dst) = (What::Movea, Ea::A(t));
            } else {
                (i.dst, i.dst_at) = operand(op >> 6 & 7, top, size, here, &mut len, word, &mut loose)?;
                if !i.dst.has(DATA | ALT) {
                    return None;
                }
                i.what = What::Move;
            }
        }
        4 if op == 0x4afc => i.what = What::Illegal,
        4 if high => {
            (i.dst, i.dst_put) = (if op & 0x40 != 0 { Ea::A(t) } else { Ea::D(t) }, r9);
            match op >> 6 & 3 {
                2 => {
                    (i.src, i.src_at) = ea!(2, DATA);
                    (i.what, i.size) = (What::Chk, 2);
                }
                3 => {
                    (i.src, i.src_at) = ea!(4, CTRL);
                    (i.what, i.size) = (What::Lea, 4);
                }
                _ => return None,
            }
        }
        4 => match (top, op >> 6 & 3) {
            (0, 3) => {
                (i.dst, i.dst_at) = ea!(2, DATA | ALT);
                (i.what, i.size) = (What::FromSr, 2);
            }
            (2 | 3, 3) => {
                (i.src, i.src_at) = ea!(2, DATA);
                (i.what, i.size) = (if top == 2 { What::ToCcr } else { What::ToSr }, 2);
            }
            (0..=3, 3) => return None,
            (0..=3, _) => {
                (i.dst, i.dst_at) = ea!(sized, DATA | ALT);
                (i.what, i.size) = ([What::Negx, What::Clr, What::Neg, What::Not][usize::from(top)], sized);
            }
            (4, 0) => {
                (i.dst, i.dst_at) = ea!(1, DATA | ALT);
                (i.what, i.size) = (What::Nbcd, 1);
            }
            (4, 1) if mode == 0 => (i.what, i.dst, i.size) = (What::Swap, Ea::D(r), 4),
            (4, 1) => {
                (i.src, i.src_at) = ea!(4, CTRL);
                (i.what, i.size) = (What::Pea, 4);
            }
            (4, long) if mode == 0 => (i.what, i.dst, i.size) = (What::Ext, Ea::D(r), if long == 3 { 4 } else { 2 }),
            (4 | 6, long @ (2 | 3)) => {
                i.n = word(2)?.into();
                len = 4;
                let size = if long == 3 { 4 } else { 2 };
                (i.src, i.src_at) = operand(mode, reg, size, here, &mut len, word, &mut loose)?;
                let fits = if top == 4 {
                    i.src.has(CTRL | ALT) || matches!(i.src, Ea::Pre(_))
                } else {
                    i.src.has(CTRL) || matches!(i.src, Ea::Post(_))
                };
                if !fits {
                    return None;
                }
                (i.what, i.size) = (if top == 4 { What::Save } else { What::Load }, size);
            }
            (5, 3) => {
                (i.dst, i.dst_at) = ea!(1, DATA | ALT);
                (i.what, i.size) = (What::Tas, 1);
            }
            (5, _) => {
                (i.dst, i.dst_at) = ea!(sized, DATA | ALT);
                (i.what, i.size) = (What::Tst, sized);
            }
            (7, _) => match op & 0xff {
                0x40..=0x4f => (i.what, i.n) = (What::Trap, u32::from(op & 15)),
                0x50..=0x57 => {
                    (i.what, i.dst, i.n) = (What::Link, Ea::A(r), word(2)?.into());
                    len = 4;
                }
                0x58..=0x5f => (i.what, i.dst) = (What::Unlk, Ea::A(r)),
                0x60..=0x6f => (i.what, i.dst, i.n) = (What::Usp, Ea::A(r), u32::from(op >> 3 & 1)),
                0x70 => i.what = What::Reset,
                0x71 => i.what = What::Nop,
                0x72 => {
                    (i.what, i.n) = (What::Stop, word(2)?.into());
                    len = 4;
                }
                0x73 => i.what = What::Rte,
                0x75 => i.what = What::Rts,
                0x76 => i.what = What::Trapv,
                0x77 => i.what = What::Rtr,
                0x80..=0xff => {
                    (i.src, i.src_at) = ea!(4, CTRL);
                    (i.what, i.size) = (if op & 0x40 != 0 { What::Jmp } else { What::Jsr }, 4);
                }
                _ => return None,
            },
            _ => return None,
        },
        5 if sized == 0 => {
            i.n = u32::from(op >> 8 & 15);
            if mode == 1 {
                let away = word(2)?;
                len = 4;
                (i.what, i.dst, i.size) = (What::Dbcc, Ea::D(r), 2);
                i.to = here.wrapping_add(2).wrapping_add(away as i16 as u32);
            } else {
                (i.dst, i.dst_at) = ea!(1, DATA | ALT);
                (i.what, i.size) = (What::Scc, 1);
            }
        }
        5 => {
            (i.dst, i.dst_at) = ea!(sized, ALT);
            i.src = Ea::Quick(if top == 0 { 8 } else { top.into() });
            (i.what, i.size) = match (i.dst, high) {
                (Ea::A(_), false) => (What::Adda, 4),
                (Ea::A(_), true) => (What::Suba, 4),
                (_, false) => (What::Add, sized),
                (_, true) => (What::Sub, sized),
            };
        }
        6 => {
            let away = match op as u8 {
                0 => {
                    len = 4;
                    word(2)? as i16 as u32
                }
                0xff => return None,
                near => near as i8 as u32,
            };
            i.to = here.wrapping_add(2).wrapping_add(away);
            (i.what, i.n) = (if op >> 8 & 15 == 1 { What::Bsr } else { What::Branch }, u32::from(op >> 8 & 15));
            if i.to & 1 != 0 {
                return None;
            }
        }
        7 if !high => (i.what, i.dst, i.dst_put, i.src, i.size) = (What::Moveq, Ea::D(t), r9, Ea::Imm(op as u8 as i8 as u32), 4),
        8 | 0xc => {
            let and = op >> 12 == 0xc;
            if sized == 0 {
                (i.src, i.src_at) = ea!(2, DATA);
                (i.dst, i.dst_put, i.size) = (Ea::D(t), r9, 2);
                i.what = match (and, high) {
                    (false, false) => What::Divu,
                    (false, true) => What::Divs,
                    (true, false) => What::Mulu,
                    (true, true) => What::Muls,
                };
            } else if op & 0x1f0 == 0x100 {
                (i.what, i.size, i.dst_put) = (if and { What::Abcd } else { What::Sbcd }, 1, r9);
                (i.src, i.dst) = if mode == 0 { (Ea::D(r), Ea::D(t)) } else { (Ea::Pre(r), Ea::Pre(t)) };
            } else if and && matches!(op & 0x1f8, 0x140 | 0x148 | 0x188) {
                (i.what, i.size, i.dst_put) = (What::Exg, 4, r9);
                (i.dst, i.src) = match op & 0x1f8 {
                    0x140 => (Ea::D(t), Ea::D(r)),
                    0x148 => (Ea::A(t), Ea::A(r)),
                    _ => (Ea::D(t), Ea::A(r)),
                };
            } else {
                two!(if and { What::And } else { What::Or }, DATA);
            }
        }
        9 | 0xd => {
            let add = op >> 12 == 0xd;
            if sized == 0 {
                let size = if high { 4 } else { 2 };
                (i.src, i.src_at) = ea!(size, 0);
                (i.what, i.size, i.dst, i.dst_put) = (if add { What::Adda } else { What::Suba }, size, Ea::A(t), r9);
            } else if op & 0x130 == 0x100 {
                (i.what, i.size, i.dst_put) = (if add { What::Addx } else { What::Subx }, sized, r9);
                (i.src, i.dst) = if mode == 0 { (Ea::D(r), Ea::D(t)) } else { (Ea::Pre(r), Ea::Pre(t)) };
            } else {
                two!(if add { What::Add } else { What::Sub }, 0);
            }
        }
        0xb if sized == 0 => {
            let size = if high { 4 } else { 2 };
            (i.src, i.src_at) = ea!(size, 0);
            (i.what, i.size, i.dst, i.dst_put) = (What::Cmpa, size, Ea::A(t), r9);
        }
        0xb if !high => {
            (i.src, i.src_at) = ea!(sized, 0);
            (i.what, i.size, i.dst, i.dst_put) = (What::Cmp, sized, Ea::D(t), r9);
        }
        0xb if mode == 1 => (i.what, i.size, i.src, i.dst, i.dst_put) = (What::Cmp, sized, Ea::Post(r), Ea::Post(t), r9),
        0xb => {
            (i.dst, i.dst_at) = ea!(sized, DATA | ALT);
            (i.what, i.size, i.src, i.src_put) = (What::Eor, sized, Ea::D(t), r9);
        }
        0xe if sized == 0 => {
            if op & 0x800 != 0 {
                return None;
            }
            (i.dst, i.dst_at) = ea!(2, MEM | ALT);
            (i.what, i.size, i.n) = (What::Shift, 2, u32::from((op >> 9 & 3) << 1 | op >> 8 & 1));
        }
        0xe => {
            (i.what, i.size, i.dst, i.n) = (What::Shift, sized, Ea::D(r), u32::from((op >> 3 & 3) << 1 | op >> 8 & 1));
            (i.src, i.src_put) = if op & 0x20 != 0 { (Ea::D(t), r9) } else { (Ea::Quick(if top == 0 { 8 } else { top.into() }), r9) };
        }
        _ => return None,
    }
    (i.len, i.loose) = (len, loose);
    Some(i)
}

/// The conditions, with the flags each reads.
const CONDS: [(&str, u16); 16] = [
    ("1", 0),
    ("0", 0),
    ("!C && !Z", C | Z),
    ("C || Z", C | Z),
    ("!C", C),
    ("C", C),
    ("!Z", Z),
    ("Z", Z),
    ("!V", V),
    ("V", V),
    ("!N", N),
    ("N", N),
    ("N == V", N | V),
    ("N != V", N | V),
    ("!Z && N == V", N | V | Z),
    ("Z || N != V", N | V | Z),
];

const SHIFTS: [&str; 8] = ["ASR", "ASL", "LSR", "LSL", "ROXR", "ROXL", "ROR", "ROL"];

#[rustfmt::skip]
const TELLERS: [&str; 24] = [
    "D0b", "D1b", "D2b", "D3b", "D4b", "D5b", "D6b", "D7b", "D0w", "D1w", "D2w", "D3w", "D4w", "D5w", "D6w", "D7w",
    "D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7",
];

/// The name of a part of a data register, which the flags may tell of.
fn teller(ea: Ea, size: u8) -> Option<&'static str> {
    let Ea::D(r) = ea else { return None };
    Some(TELLERS[usize::from(size.trailing_zeros() as u8) * 8 + usize::from(r)])
}

fn bits(size: u8) -> &'static str {
    ["", "8", "16", "", "32"][usize::from(size)]
}

fn register(i: &mut Insn, name: &str, r: u8, size: u8, put: Put, at: usize) {
    i.register(name, r.into(), put, at);
    i.push(["", "b", "w", "", ""][usize::from(size)]);
}

/// The register that is added, with its sign where it is half of one.
fn index(i: &mut Insn, x: u16, at: usize) {
    let (name, long) = (if x & 0x8000 != 0 { "A" } else { "D" }, x & 0x800 != 0);
    i.push(if long { "" } else { "S16(" });
    register(i, name, (x >> 12 & 7) as u8, if long { 4 } else { 2 }, rx, at);
    i.push(if long { "" } else { ")" });
}

/// The address of an operand in memory.
fn address(i: &mut Insn, ea: Ea, at: usize, reg: Put) {
    match ea {
        Ea::Ind(r) | Ea::Post(r) | Ea::Pre(r) => register(i, "A", r, 4, reg, 0),
        Ea::Disp(r, away) => {
            register(i, "A", r, 4, reg, 0);
            if away < 0 {
                i.push(" - ").hex(u32::from(away.unsigned_abs()), 4, minus16, at);
            } else {
                i.push(" + ").hex(away as u32, 4, plus16, at);
            }
        }
        Ea::Index(r, x) => {
            register(i, "A", r, 4, reg, 0);
            i.push(" + ");
            index(i, x, at);
            let away = x as i8;
            if away < 0 {
                i.push(" - ").hex(u32::from(away.unsigned_abs()), 2, minus8, at);
            } else {
                i.push(" + ").hex(away as u32, 2, plus8, at);
            }
        }
        Ea::AbsW(v) => i.hex(v as u32, 8, signed16, at),
        Ea::AbsL(v) => i.hex(v, 8, put::be32, at),
        Ea::Pc(to) => i.hex(to, 8, put::be_rel16, at),
        Ea::PcIndex(to, x) => {
            i.hex(to, 8, near8, at);
            i.push(" + ");
            index(i, x, at);
        }
        _ => {}
    }
}

/// An operand as what the C reads or writes.
fn place(i: &mut Insn, ea: Ea, size: u8, at: usize, reg: Put) {
    match ea {
        Ea::No => {}
        Ea::D(r) => register(i, "D", r, size, reg, 0),
        Ea::A(r) => register(i, "A", r, size, reg, 0),
        Ea::Imm(v) => i.hex(
            v,
            usize::from(size) * 2,
            match size {
                1 => low8,
                2 => put::be16,
                _ => put::be32,
            },
            at,
        ),
        Ea::Quick(v) => i.hex(v, 1, quick, 0),
        _ => {
            i.push(match ea {
                Ea::Post(_) => "POST",
                Ea::Pre(_) => "PRE",
                _ => "M",
            });
            i.push(bits(size)).push("(");
            address(i, ea, at, reg);
            i.push(")");
        }
    }
}

fn render(i: &mut Insn, ins: &Ins, live: u16) {
    let size = ins.size;
    let loud = |mask: u16| live & mask != 0;
    let s = |i: &mut Insn| place(i, ins.src, size, ins.src_at, ins.src_put);
    let d = |i: &mut Insn| place(i, ins.dst, size, ins.dst_at, ins.dst_put);
    // The source with its sign, for an address register.
    let wide = |i: &mut Insn| {
        let narrow = size == 2 && !matches!(ins.src, Ea::Quick(_));
        i.push(if narrow { "S16(" } else { "" });
        s(i);
        i.push(if narrow { ")" } else { "" });
    };
    // Two operands that C would not take in the processor's order.
    let tangled = ins.src.steps() && ins.dst.of_address() || ins.dst.steps() && ins.src.of_address();
    let two = |i: &mut Insn, name: &str, sized: bool| {
        i.push(name).push(if sized { bits(size) } else { "" }).push("(");
        d(i);
        i.push(", ");
        s(i);
        i.push(")");
    };
    let one = |i: &mut Insn, name: &str| {
        i.push(name).push("(");
        d(i);
        i.push(")");
    };
    let with = |i: &mut Insn, name: &str, operator: &str, writes: u16| {
        if loud(writes) || tangled {
            two(i, name, false);
        } else {
            d(i);
            i.push(operator);
            s(i);
        }
        (i.writes, i.tells) = (writes, teller(ins.dst, size));
    };
    let cond = CONDS[ins.n as usize & 15];
    match ins.what {
        What::Move => {
            if tangled {
                two(i, "MOVE", false);
            } else {
                d(i);
                i.push(" = ");
                if loud(NZVC) {
                    i.push("TEST").push(bits(size)).push("(");
                    s(i);
                    i.push(")");
                } else {
                    s(i);
                }
                i.tells = teller(ins.dst, size);
            }
            i.writes = NZVC;
        }
        What::Moveq => {
            d(i);
            i.push(if loud(NZVC) { " = TEST32(" } else { " = " });
            let Ea::Imm(v) = ins.src else { return };
            i.hex(v, 8, signed8, 0);
            i.push(if loud(NZVC) { ")" } else { "" });
            (i.writes, i.tells) = (NZVC, teller(ins.dst, 4));
        }
        What::Movea | What::Adda | What::Suba => {
            let (name, operator) = match ins.what {
                What::Movea => ("LOAD(", " = "),
                What::Adda => ("ADDA(", " += "),
                _ => ("SUBA(", " -= "),
            };
            i.push(if ins.src.steps() { name } else { "" });
            place(i, ins.dst, 4, 0, ins.dst_put);
            i.push(if ins.src.steps() { ", " } else { operator });
            wide(i);
            i.push(if ins.src.steps() { ")" } else { "" });
        }
        What::Cmpa => {
            i.push("CMP32(");
            place(i, ins.dst, 4, 0, ins.dst_put);
            i.push(", ");
            wide(i);
            i.push(")");
            i.writes = NZVC;
        }
        What::Add => with(i, "ADD", " += ", ALL),
        What::Sub => with(i, "SUB", " -= ", ALL),
        What::And => with(i, "AND", " &= ", NZVC),
        What::Or => with(i, "OR", " |= ", NZVC),
        What::Eor => with(i, "EOR", " ^= ", NZVC),
        What::Addx | What::Subx => {
            two(i, if ins.what == What::Addx { "ADDX" } else { "SUBX" }, false);
            (i.reads, i.writes) = (X | Z, ALL);
        }
        What::Cmp => {
            two(i, "CMP", true);
            i.writes = NZVC;
        }
        What::Tst => {
            i.push("TST").push(bits(size)).push("(");
            d(i);
            i.push(")");
            i.writes = NZVC;
        }
        What::Clr => {
            if loud(NZVC) {
                one(i, "CLR");
            } else {
                d(i);
                i.push(" = 0");
            }
            i.writes = NZVC;
        }
        What::Neg | What::Negx | What::Not => {
            one(
                i,
                match ins.what {
                    What::Neg => "NEG",
                    What::Negx => "NEGX",
                    _ => "NOT",
                },
            );
            i.reads = if ins.what == What::Negx { X | Z } else { 0 };
            i.writes = if ins.what == What::Not { NZVC } else { ALL };
            // With a borrow the zero flag is of more than this.
            i.tells = teller(ins.dst, size).filter(|_| ins.what != What::Negx);
        }
        What::Ext | What::Swap => {
            // The part that is the whole afterwards: `EXT(D0w)` is of its low byte.
            i.push(if ins.what == What::Swap { "SWAP(" } else { "EXT(" });
            place(i, ins.dst, size, 0, r0);
            i.push(")");
            (i.writes, i.tells) = (NZVC, teller(ins.dst, size));
        }
        What::Shift => {
            let kind = ins.n as usize;
            let plain = matches!(kind, 2 | 3) && matches!(ins.src, Ea::Quick(_)) && !loud(ALL);
            if plain {
                d(i);
                i.push(if kind == 3 { " <<= " } else { " >>= " });
            } else {
                i.push(SHIFTS[kind]).push("(");
                d(i);
                i.push(", ");
            }
            match ins.src {
                Ea::No => _ = i.push("1"),
                src => place(i, src, 4, 0, r9),
            }
            i.push(if plain { "" } else { ")" });
            // By nothing, which a register may say, the flag stays.
            i.reads = if kind >> 1 == 2 || matches!(ins.src, Ea::D(_)) { X } else { 0 };
            (i.writes, i.tells) = (if kind >> 1 == 3 { NZVC } else { ALL }, teller(ins.dst, size));
        }
        What::Bit => {
            i.push(["BTST(", "BCHG(", "BCLR(", "BSET("][ins.n as usize & 3]);
            d(i);
            i.push(", ");
            match ins.src {
                Ea::Imm(n) => i.hex(n, 2, low8, 2),
                src => place(i, src, 4, 0, r9),
            }
            i.push(")");
            i.writes = Z;
        }
        What::Movep => {
            i.push(if ins.n & 2 == 0 { "MOVEP_LOAD(" } else { "MOVEP_SAVE(" });
            if ins.n & 2 == 0 {
                place(i, ins.dst, size, 0, r9);
                i.push(", ");
            }
            address(i, ins.src, 2, r0);
            if ins.n & 2 != 0 {
                i.push(", ");
                place(i, ins.dst, size, 0, r9);
            }
            i.push(")");
        }
        What::Branch | What::Bsr => {
            i.flow = if ins.what == What::Bsr { Flow::Call } else { Flow::Goto };
            i.target = Some(ins.to);
            if ins.n > 1 {
                (i.cond, i.reads) = (Some(cond.0.to_owned()), cond.1);
            }
            i.holes.push(if ins.len == 2 { Hole { put: branch8, at: 0 } } else { Hole { put: put::be_rel16, at: 2 } });
        }
        What::Dbcc => {
            if ins.n == 1 {
                d(i);
                i.push("-- != 0");
            } else {
                i.push("LOOP_UNLESS(").push(cond.0).push(", ");
                d(i);
                i.push(")");
            }
            (i.cond, i.reads) = (Some(std::mem::take(&mut i.text)), cond.1);
            (i.flow, i.target) = (Flow::Goto, Some(ins.to));
            i.holes.push(Hole { put: put::be_rel16, at: 2 });
        }
        What::Scc => {
            i.push("SCC(");
            d(i);
            i.push(", ").push(cond.0).push(")");
            i.reads = cond.1;
        }
        What::Jmp | What::Jsr => {
            let call = ins.what == What::Jsr;
            let known = match ins.src {
                Ea::AbsW(v) => Some((v as u32, signed16 as Put)),
                Ea::AbsL(v) => Some((v, put::be32 as Put)),
                Ea::Pc(to) => Some((to, put::be_rel16 as Put)),
                _ => None,
            };
            match known {
                Some((to, put)) if to & 1 == 0 => {
                    (i.flow, i.target) = (if call { Flow::Call } else { Flow::Goto }, Some(to));
                    i.holes.push(Hole { put, at: 2 });
                }
                _ => {
                    i.flow = if call { Flow::Call } else { Flow::Out };
                    i.push(if call { "CALL_TO(" } else { "JUMP_TO(" });
                    address(i, ins.src, 2, r0);
                    i.push(")");
                }
            }
        }
        What::Lea | What::Pea => {
            if ins.what == What::Lea {
                place(i, ins.dst, 4, 0, r9);
                i.push(" = ");
            } else {
                i.push("PUSH32(");
            }
            address(i, ins.src, 2, r0);
            i.push(if ins.what == What::Pea { ")" } else { "" });
        }
        What::Rts | What::Rte | What::Rtr => {
            i.push(match ins.what {
                What::Rts => "return",
                What::Rte => "RETURN_IRQ()",
                _ => "RETURN_CCR()",
            });
            i.flow = Flow::Back;
            i.writes = if ins.what == What::Rts { 0 } else { ALL };
        }
        What::Trap => {
            i.push("TRAP(").hex(ins.n, 1, nibble, 0);
            i.push(")");
            i.odd = true;
        }
        What::Trapv | What::Illegal | What::Reset | What::Nop => {
            i.push(match ins.what {
                What::Trapv => "TRAPV()",
                What::Illegal => "ILLEGAL()",
                What::Reset => "RESET()",
                _ => "NOP()",
            });
            i.odd = matches!(ins.what, What::Trapv | What::Illegal);
            i.reads = if ins.what == What::Trapv { V } else { 0 };
            if ins.what == What::Illegal {
                i.flow = Flow::Out;
            }
        }
        What::Chk => {
            i.push("CHK(");
            place(i, ins.dst, 2, 0, r9);
            i.push(", ");
            s(i);
            i.push(")");
            (i.odd, i.writes) = (true, N);
        }
        What::Link => {
            i.push("LINK(");
            d(i);
            i.push(", ").hex(ins.n, 4, put::be16, 2);
            i.push(")");
        }
        What::Unlk => {
            i.push("UNLK(");
            d(i);
            i.push(")");
        }
        What::Exg => two(i, "EXG", false),
        What::Save | What::Load => {
            let stack = ins.src.steps();
            i.push(match (ins.what, stack) {
                (What::Save, true) => "PUSH_ALL",
                (What::Save, false) => "SAVE_ALL",
                (_, true) => "POP_ALL",
                _ => "LOAD_ALL",
            });
            i.push(bits(size)).push("(");
            address(i, ins.src, ins.src_at, r0);
            i.push(", ").hex(ins.n, 4, put::be16, 2);
            i.push(")");
        }
        What::Mulu | What::Muls | What::Divu | What::Divs => {
            i.push(match ins.what {
                What::Mulu => "MULU(",
                What::Muls => "MULS(",
                What::Divu => "DIVU(",
                _ => "DIVS(",
            });
            place(i, ins.dst, 4, 0, r9);
            i.push(", ");
            s(i);
            i.push(")");
            // A quotient that does not fit leaves the zero flag.
            let product = matches!(ins.what, What::Mulu | What::Muls);
            (i.writes, i.reads) = (NZVC, if product { 0 } else { Z });
            i.tells = teller(ins.dst, 4).filter(|_| product);
        }
        What::Abcd | What::Sbcd => {
            two(i, if ins.what == What::Abcd { "ABCD" } else { "SBCD" }, false);
            (i.reads, i.writes) = (X | Z, X | Z | C);
        }
        What::Nbcd => {
            i.push("NBCD(");
            d(i);
            i.push(")");
            (i.reads, i.writes) = (X | Z, X | Z | C);
        }
        What::Tas => {
            i.push("TAS(");
            d(i);
            i.push(")");
            i.writes = NZVC;
        }
        What::ToCcr | What::ToSr => {
            i.push(if ins.what == What::ToCcr { "SET_CCR(" } else { "SET_SR(" });
            s(i);
            i.push(")");
            i.writes = ALL;
        }
        What::FromSr => {
            i.push("GET_SR(");
            d(i);
            i.push(")");
            i.reads = ALL;
        }
        What::CcrOp | What::SrOp => {
            i.push(if ins.what == What::CcrOp { "SET_CCR(CCR() " } else { "SET_SR(SR() " });
            i.push(["| ", "& ", "", "", "", "^ "][ins.n as usize]);
            s(i);
            i.push(")");
            (i.reads, i.writes) = (ALL, ALL);
        }
        What::Usp => {
            i.push(if ins.n == 0 { "SET_USP(" } else { "GET_USP(" });
            d(i);
            i.push(")");
        }
        What::Stop => {
            i.push("STOP(").hex(ins.n, 4, put::be16, 2);
            i.push(")");
            i.writes = ALL;
        }
    }
}

pub struct M68k;

const REGISTERS: &[&str] = &["D", "A"];

pub fn table() -> &'static Table {
    static TABLE: LazyLock<Table> = LazyLock::new(|| Table::new(&M68k));
    &TABLE
}

/// The further words an operand has, in every way that is another statement.
fn ways(ea: Ea) -> Vec<[u8; 2]> {
    match ea {
        Ea::Disp(..) => vec![[0, 0], [0xff, 0xff]],
        Ea::Index(..) | Ea::PcIndex(..) => [0, 0x08, 0x80, 0x88]
            .iter()
            .flat_map(|high| [[*high, 0], [*high, if matches!(ea, Ea::Index(..)) { 0xff } else { 0 }]])
            .collect(),
        _ => vec![[0, 0]],
    }
}

impl Isa for M68k {
    fn name(&self) -> &'static str {
        "m68k"
    }

    fn header(&self) -> &'static str {
        include_str!("code/m68k.h")
    }

    fn read(&self, bytes: &[u8], at: u32, _: u8, live: u16) -> Option<Insn> {
        if bytes.len() < 2 || at & 1 != 0 {
            return None;
        }
        let mut word = |at: usize| bytes.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
        let ins = decode(word(0)?, at, &mut word).filter(|i| !i.loose)?;
        let mut i = Insn { len: ins.len, ..Insn::default() };
        render(&mut i, &ins, live);
        Some(i)
    }

    fn shapes(&self) -> Vec<(Vec<u8>, u8)> {
        let mut out: Vec<Vec<u8>> = Vec::new();
        for op in 0..=0xffffu16 {
            // The numbers in an instruction's first word are nothing, as far as they can be.
            let other = match op >> 12 {
                6 => !matches!(op & 0xff, 0 | 2),
                7 => op & 0xff != 0,
                5 if op & 0xc0 != 0xc0 => op & 0xe00 != 0,
                0xe if op & 0xc0 != 0xc0 && op & 0x20 == 0 => op & 0xe00 != 0,
                4 if op & 0xff0 == 0xe40 => op & 15 != 0,
                _ => false,
            };
            let Some(ins) = decode(op, 0x1000, &mut |_| Some(0)).filter(|_| !other) else { continue };
            for first in ways(ins.src) {
                for second in ways(ins.dst) {
                    let mut bytes = vec![0; ins.len];
                    bytes[..2].copy_from_slice(&op.to_be_bytes());
                    for (ea, at, way) in [(ins.src, ins.src_at, first), (ins.dst, ins.dst_at, second)] {
                        if matches!(ea, Ea::Disp(..) | Ea::Index(..) | Ea::PcIndex(..)) {
                            bytes[at..at + 2].copy_from_slice(&way);
                        }
                    }
                    // And so are its registers.
                    let Some(insn) = self.read(&bytes, 0x1000, 0, 0) else { continue };
                    let text = format!("{} {}", insn.cond.as_deref().unwrap_or_default(), insn.text);
                    if key(REGISTERS, &text).1.iter().all(|(value, digits)| *digits != 0 || *value == 0) {
                        out.push(bytes);
                    }
                }
            }
        }
        // The shorter of two that say the same, and a branch before a jump.
        out.sort_by_key(|bytes| (bytes.len(), bytes[0] >> 4 != 6));
        out.into_iter().map(|bytes| (bytes, 0)).collect()
    }

    fn flags(&self) -> u16 {
        ALL
    }

    fn zero_sign(&self) -> u16 {
        N | Z
    }

    fn registers(&self) -> &'static [&'static str] {
        REGISTERS
    }

    fn tellers(&self) -> &'static [&'static str] {
        &TELLERS
    }

    fn told(&self) -> &'static [(&'static str, &'static str)] {
        &[("Z", "R == 0"), ("!Z", "R != 0"), ("N", "SIGNED(R) < 0"), ("!N", "SIGNED(R) >= 0")]
    }

    fn test(&self, register: &str) -> Option<String> {
        let size = match register.as_bytes().last() {
            Some(b'b') => "8",
            Some(b'w') => "16",
            _ => "32",
        };
        Some(format!("TST{size}({register})"))
    }

    fn compares(&self) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
        macro_rules! sized {
            ($bits:literal) => {
                [
                    (
                        concat!("CMP", $bits),
                        &[
                            ("Z", "=="),
                            ("!Z", "!="),
                            ("C", "<"),
                            ("!C", ">="),
                            ("!C && !Z", ">"),
                            ("C || Z", "<="),
                            ("N != V", concat!("S", $bits, "<")),
                            ("N == V", concat!("S", $bits, ">=")),
                            ("!Z && N == V", concat!("S", $bits, ">")),
                            ("Z || N != V", concat!("S", $bits, "<=")),
                        ] as Conds,
                    ),
                    (
                        concat!("TST", $bits),
                        &[
                            ("Z", "=="),
                            ("!Z", "!="),
                            ("N", concat!("S", $bits, "<")),
                            ("!N", concat!("S", $bits, ">=")),
                            ("!Z && N == V", concat!("S", $bits, ">")),
                            ("Z || N != V", concat!("S", $bits, "<=")),
                        ] as Conds,
                    ),
                ]
            };
        }
        type Conds = &'static [(&'static str, &'static str)];
        static ALL: [[(&str, Conds); 2]; 3] = [sized!("8"), sized!("16"), sized!("32")];
        ALL.as_flattened()
    }

    fn contraries(&self) -> &'static [(&'static str, &'static str)] {
        &[("!C && !Z", "C || Z"), ("N == V", "N != V"), ("!Z && N == V", "Z || N != V")]
    }

    fn nop(&self) -> &'static [u8] {
        &[0x4e, 0x71]
    }

    fn align(&self) -> u32 {
        2
    }
}

/// What the processor is wired to. A value of several bytes is read and written at once.
pub trait Bus {
    fn read(&mut self, at: u32, size: u8) -> u32;
    fn write(&mut self, at: u32, size: u8, value: u32);

    /// A word of the program.
    fn fetch(&mut self, at: u32) -> u16 {
        self.read(at, 2) as u16
    }

    /// The highest level something asks at.
    fn level(&mut self) -> u8 {
        0
    }

    /// The processor answers that level.
    fn taken(&mut self, _level: u8) {}
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Core {
    pub d: [u32; 8],
    pub a: [u32; 8],
    pub pc: u32,
    pub sr: u16,
    /// The stack of the mode it is not in.
    pub other: u32,
    pub stopped: bool,
    cycles: u32,
}

enum Loc {
    D(usize),
    A(usize),
    Mem(u32),
    Val(u32),
}

fn mask(size: u8) -> u32 {
    [0, 0xff, 0xffff, 0, 0xffff_ffff][usize::from(size)]
}

fn top(size: u8) -> u32 {
    1 << (u32::from(size) * 8 - 1)
}

/// With its sign, as 32 bits.
fn extend(value: u32, size: u8) -> u32 {
    match size {
        1 => value as i8 as u32,
        2 => value as i16 as u32,
        _ => value,
    }
}

impl Core {
    pub fn reset(&mut self, bus: &mut dyn Bus) {
        *self = Self { sr: 0x2700, ..Self::default() };
        self.a[7] = bus.read(0, 4);
        self.pc = bus.read(4, 4);
    }

    fn read(&mut self, bus: &mut dyn Bus, at: u32, size: u8) -> u32 {
        self.cycles += if size == 4 { 8 } else { 4 };
        bus.read(at & 0xff_ffff, size)
    }

    fn write(&mut self, bus: &mut dyn Bus, at: u32, size: u8, value: u32) {
        self.cycles += if size == 4 { 8 } else { 4 };
        bus.write(at & 0xff_ffff, size, value & mask(size));
    }

    fn push(&mut self, bus: &mut dyn Bus, size: u8, value: u32) {
        self.a[7] = self.a[7].wrapping_sub(size.into());
        self.write(bus, self.a[7], size, value);
    }

    fn pop(&mut self, bus: &mut dyn Bus, size: u8) -> u32 {
        let value = self.read(bus, self.a[7], size);
        self.a[7] = self.a[7].wrapping_add(size.into());
        value
    }

    pub fn set_sr(&mut self, value: u16) {
        let was = self.sr & 0x2000;
        self.sr = value & 0xa71f;
        if self.sr & 0x2000 != was {
            std::mem::swap(&mut self.a[7], &mut self.other);
        }
    }

    /// Goes through a vector, with where to come back to.
    fn exception(&mut self, bus: &mut dyn Bus, vector: u32, back: u32) {
        let was = self.sr;
        self.set_sr(was | 0x2000);
        self.sr &= !0x8000;
        self.push(bus, 4, back);
        self.push(bus, 2, was.into());
        self.pc = self.read(bus, vector * 4, 4);
        self.cycles += 20;
    }

    fn flag(&mut self, flag: u16, on: bool) {
        self.sr = if on { self.sr | flag } else { self.sr & !flag };
    }

    fn has(&self, flag: u16) -> bool {
        self.sr & flag != 0
    }

    fn test(&self, cond: u32) -> bool {
        let (n, z, v, c) = (self.has(N), self.has(Z), self.has(V), self.has(C));
        let yes = match cond >> 1 {
            0 => true,
            1 => !c && !z,
            2 => !c,
            3 => !z,
            4 => !v,
            5 => !n,
            6 => n == v,
            _ => !z && n == v,
        };
        yes == (cond & 1 == 0)
    }

    /// The flags of a value that was moved.
    fn told(&mut self, value: u32, size: u8) {
        self.sr &= !NZVC;
        self.flag(N, value & top(size) != 0);
        self.flag(Z, value & mask(size) == 0);
    }

    fn add(&mut self, a: u32, b: u32, x: u32, size: u8, keep: bool) -> u32 {
        let all = u64::from(a) + u64::from(b) + u64::from(x);
        let out = all as u32 & mask(size);
        self.flag(C | X, all > u64::from(mask(size)));
        self.flag(V, !(a ^ b) & (a ^ out) & top(size) != 0);
        self.flag(N, out & top(size) != 0);
        if !keep || out != 0 {
            self.flag(Z, out == 0);
        }
        out
    }

    fn sub(&mut self, a: u32, b: u32, x: u32, size: u8, keep: bool, extend: bool) -> u32 {
        let out = a.wrapping_sub(b).wrapping_sub(x) & mask(size);
        self.flag(if extend { C | X } else { C }, u64::from(b) + u64::from(x) > u64::from(a));
        self.flag(V, (a ^ b) & (a ^ out) & top(size) != 0);
        self.flag(N, out & top(size) != 0);
        if !keep || out != 0 {
            self.flag(Z, out == 0);
        }
        out
    }

    fn shift(&mut self, kind: u32, value: u32, count: u32, size: u8) -> u32 {
        let (mask, top) = (mask(size), top(size));
        let left = kind & 1 != 0;
        let mut v = value & mask;
        let (mut carry, mut over) = (kind >> 1 == 2 && self.has(X), false);
        for _ in 0..count {
            let x = u32::from(self.has(X));
            carry = v & if left { top } else { 1 } != 0;
            let fill = match kind >> 1 {
                0 if !left => v & top,
                0 | 1 => 0,
                2 => x * if left { 1 } else { top },
                _ => u32::from(carry) * if left { 1 } else { top },
            };
            let new = if left { v << 1 & mask } else { v >> 1 } | fill;
            over |= (new ^ v) & top != 0;
            v = new;
            if kind >> 1 != 3 {
                self.flag(X, carry);
            }
        }
        self.told(v, size);
        self.flag(C, carry);
        self.flag(V, over && kind == 1);
        v
    }

    fn decimal(&mut self, a: u32, b: u32, minus: bool) -> u32 {
        let x = i32::from(self.has(X));
        let (a, b) = (a as i32, b as i32);
        let (mut low, mut high) =
            if minus { ((a & 15) - (b & 15) - x, (a >> 4) - (b >> 4)) } else { ((a & 15) + (b & 15) + x, (a >> 4) + (b >> 4)) };
        let carry;
        if minus {
            if low < 0 {
                low += 10;
                high -= 1;
            }
            carry = high < 0;
            high += if carry { 10 } else { 0 };
        } else {
            if low > 9 {
                low -= 10;
                high += 1;
            }
            carry = high > 9;
            high -= if carry { 10 } else { 0 };
        }
        let out = (high * 16 + low) as u32 & 0xff;
        self.flag(C | X, carry);
        if out != 0 {
            self.flag(Z, false);
        }
        out
    }

    fn index(&self, x: u16) -> u32 {
        let r = usize::from(x >> 12 & 7);
        let value = if x & 0x8000 != 0 { self.a[r] } else { self.d[r] };
        if x & 0x800 != 0 { value } else { value as i16 as u32 }
    }

    fn locate(&mut self, ea: Ea, size: u8) -> Loc {
        // A byte on the stack is two, so that it stays even.
        let step = |r: u8| if size == 1 && r == 7 { 2 } else { u32::from(size) };
        match ea {
            Ea::D(r) => Loc::D(r.into()),
            Ea::A(r) => Loc::A(r.into()),
            Ea::Ind(r) => Loc::Mem(self.a[usize::from(r)]),
            Ea::Post(r) => {
                let at = self.a[usize::from(r)];
                self.a[usize::from(r)] = at.wrapping_add(step(r));
                Loc::Mem(at)
            }
            Ea::Pre(r) => {
                self.a[usize::from(r)] = self.a[usize::from(r)].wrapping_sub(step(r));
                Loc::Mem(self.a[usize::from(r)])
            }
            Ea::Disp(r, away) => Loc::Mem(self.a[usize::from(r)].wrapping_add(away as u32)),
            Ea::Index(r, x) => Loc::Mem(self.a[usize::from(r)].wrapping_add(self.index(x)).wrapping_add(x as i8 as u32)),
            Ea::AbsW(v) => Loc::Mem(v as u32),
            Ea::AbsL(v) | Ea::Pc(v) => Loc::Mem(v),
            Ea::PcIndex(to, x) => Loc::Mem(to.wrapping_add(self.index(x))),
            Ea::Imm(v) | Ea::Quick(v) => Loc::Val(v),
            Ea::No => Loc::Val(0),
        }
    }

    fn load(&mut self, bus: &mut dyn Bus, loc: &Loc, size: u8) -> u32 {
        match *loc {
            Loc::D(r) => self.d[r] & mask(size),
            Loc::A(r) => self.a[r] & mask(size),
            Loc::Mem(at) => self.read(bus, at, size),
            Loc::Val(v) => v & mask(size),
        }
    }

    fn store(&mut self, bus: &mut dyn Bus, loc: &Loc, size: u8, value: u32) {
        match *loc {
            Loc::D(r) => self.d[r] = self.d[r] & !mask(size) | value & mask(size),
            Loc::A(r) => self.a[r] = value,
            Loc::Mem(at) => self.write(bus, at, size, value),
            Loc::Val(_) => {}
        }
    }

    fn value(&mut self, bus: &mut dyn Bus, ea: Ea, size: u8) -> u32 {
        let loc = self.locate(ea, size);
        self.load(bus, &loc, size)
    }

    fn address(&mut self, ea: Ea) -> u32 {
        match self.locate(ea, 4) {
            Loc::Mem(at) => at,
            _ => 0,
        }
    }

    /// One of the sixteen registers, the data registers first.
    fn register(&mut self, n: usize) -> &mut u32 {
        if n < 8 { &mut self.d[n] } else { &mut self.a[n - 8] }
    }

    /// Runs an instruction, or answers an interrupt; gives the cycles it took.
    pub fn step(&mut self, bus: &mut dyn Bus) -> u32 {
        self.cycles = 0;
        let level = bus.level();
        if level == 7 || u16::from(level) > self.sr >> 8 & 7 {
            self.stopped = false;
            bus.taken(level);
            self.exception(bus, 24 + u32::from(level), self.pc);
            self.sr = self.sr & !0x700 | u16::from(level) << 8;
            return self.cycles + 10;
        }
        if self.stopped {
            return 4;
        }
        let here = self.pc;
        let op = bus.fetch(here & 0xff_ffff);
        let Some(ins) = decode(op, here, &mut |at| Some(bus.fetch(here.wrapping_add(at as u32) & 0xff_ffff))) else {
            let vector = match op >> 12 {
                0xa => 10,
                0xf => 11,
                _ => 4,
            };
            self.exception(bus, vector, here);
            return self.cycles + 4;
        };
        self.pc = here.wrapping_add(ins.len as u32);
        self.cycles += 2 * ins.len as u32;
        self.run(bus, &ins, here);
        self.cycles
    }

    fn run(&mut self, bus: &mut dyn Bus, i: &Ins, here: u32) {
        let size = i.size;
        let x = u32::from(self.has(X));
        match i.what {
            What::Move | What::Moveq => {
                let value = self.value(bus, i.src, size);
                let to = self.locate(i.dst, size);
                self.told(value, size);
                self.store(bus, &to, size, value);
            }
            What::Movea | What::Adda | What::Suba | What::Cmpa => {
                let value = self.value(bus, i.src, size);
                let value = if matches!(i.src, Ea::Quick(_)) { value } else { extend(value, size) };
                let Ea::A(r) = i.dst else { return };
                let was = self.a[usize::from(r)];
                self.a[usize::from(r)] = match i.what {
                    What::Movea => value,
                    What::Adda => was.wrapping_add(value),
                    What::Suba => was.wrapping_sub(value),
                    _ => {
                        self.sub(was, value, 0, 4, false, false);
                        was
                    }
                };
            }
            What::Add | What::Sub | What::And | What::Or | What::Eor | What::Addx | What::Subx | What::Abcd | What::Sbcd => {
                let value = self.value(bus, i.src, size);
                let to = self.locate(i.dst, size);
                let was = self.load(bus, &to, size);
                let new = match i.what {
                    What::Add => self.add(was, value, 0, size, false),
                    What::Sub => self.sub(was, value, 0, size, false, true),
                    What::Addx => self.add(was, value, x, size, true),
                    What::Subx => self.sub(was, value, x, size, true, true),
                    What::Abcd => self.decimal(was, value, false),
                    What::Sbcd => self.decimal(was, value, true),
                    what => {
                        let new = match what {
                            What::And => was & value,
                            What::Or => was | value,
                            _ => was ^ value,
                        };
                        self.told(new, size);
                        new
                    }
                };
                self.store(bus, &to, size, new);
            }
            What::Cmp => {
                let value = self.value(bus, i.src, size);
                let was = self.value(bus, i.dst, size);
                self.sub(was, value, 0, size, false, false);
            }
            What::Tst => {
                let value = self.value(bus, i.dst, size);
                self.told(value, size);
            }
            What::Clr | What::Neg | What::Negx | What::Not | What::Nbcd | What::Tas | What::Scc => {
                let to = self.locate(i.dst, size);
                let was = if matches!(i.what, What::Clr | What::Scc) { 0 } else { self.load(bus, &to, size) };
                let new = match i.what {
                    What::Neg => self.sub(0, was, 0, size, false, true),
                    What::Negx => self.sub(0, was, x, size, true, true),
                    What::Nbcd => self.decimal(0, was, true),
                    What::Scc => 0xff * u32::from(self.test(i.n)),
                    what => {
                        let new = match what {
                            What::Clr => 0,
                            What::Not => !was & mask(size),
                            _ => was,
                        };
                        self.told(new, size);
                        if what == What::Tas { was | 0x80 } else { new }
                    }
                };
                self.store(bus, &to, size, new);
            }
            What::Ext | What::Swap => {
                let Ea::D(r) = i.dst else { return };
                let was = self.d[usize::from(r)];
                self.d[usize::from(r)] = match (i.what, size) {
                    (What::Swap, _) => was.rotate_left(16),
                    (_, 2) => was & 0xffff_0000 | u32::from(was as i8 as u16),
                    _ => was as i16 as u32,
                };
                self.told(self.d[usize::from(r)], size);
            }
            What::Shift => {
                let count = match i.src {
                    Ea::Quick(n) => n,
                    Ea::D(r) => self.d[usize::from(r)] & 63,
                    _ => 1,
                };
                let to = self.locate(i.dst, size);
                let was = self.load(bus, &to, size);
                let new = self.shift(i.n, was, count, size);
                self.store(bus, &to, size, new);
                self.cycles += 2 + 2 * count;
            }
            What::Bit => {
                let n = self.value(bus, i.src, 4) % (u32::from(size) * 8);
                let to = self.locate(i.dst, size);
                let was = self.load(bus, &to, size);
                self.flag(Z, was >> n & 1 == 0);
                match i.n {
                    0 => {}
                    1 => self.store(bus, &to, size, was ^ 1 << n),
                    2 => self.store(bus, &to, size, was & !(1 << n)),
                    _ => self.store(bus, &to, size, was | 1 << n),
                }
            }
            What::Movep => {
                let at = self.address(i.src);
                let Ea::D(r) = i.dst else { return };
                let count = u32::from(size);
                if i.n & 2 == 0 {
                    let value = (0..count).fold(0, |all, n| all << 8 | self.read(bus, at.wrapping_add(n * 2), 1));
                    self.d[usize::from(r)] = self.d[usize::from(r)] & !mask(size) | value;
                } else {
                    for n in 0..count {
                        self.write(bus, at.wrapping_add(n * 2), 1, self.d[usize::from(r)] >> ((count - 1 - n) * 8) & 0xff);
                    }
                }
            }
            What::Branch => {
                if self.test(i.n) {
                    self.pc = i.to;
                    self.cycles += 2;
                }
            }
            What::Bsr => {
                self.push(bus, 4, self.pc);
                self.pc = i.to;
            }
            What::Dbcc => {
                let Ea::D(r) = i.dst else { return };
                if !self.test(i.n) {
                    let count = (self.d[usize::from(r)] as u16).wrapping_sub(1);
                    self.d[usize::from(r)] = self.d[usize::from(r)] & 0xffff_0000 | u32::from(count);
                    if count != 0xffff {
                        self.pc = i.to;
                    }
                }
                self.cycles += 2;
            }
            What::Jmp | What::Jsr => {
                let to = self.address(i.src);
                if i.what == What::Jsr {
                    self.push(bus, 4, self.pc);
                }
                self.pc = to;
                self.cycles += 4;
            }
            What::Lea | What::Pea => {
                let at = self.address(i.src);
                match i.dst {
                    Ea::A(r) => self.a[usize::from(r)] = at,
                    _ => self.push(bus, 4, at),
                }
            }
            What::Rts => self.pc = self.pop(bus, 4),
            What::Rte => {
                let sr = self.pop(bus, 2) as u16;
                self.pc = self.pop(bus, 4);
                self.set_sr(sr);
            }
            What::Rtr => {
                let flags = self.pop(bus, 2) as u16;
                self.sr = self.sr & !ALL | flags & ALL;
                self.pc = self.pop(bus, 4);
            }
            What::Trap => self.exception(bus, 32 + i.n, self.pc),
            What::Trapv => {
                if self.has(V) {
                    self.exception(bus, 7, self.pc);
                }
            }
            What::Illegal => self.exception(bus, 4, here),
            What::Chk => {
                let bound = self.value(bus, i.src, 2) as i16;
                let Ea::D(r) = i.dst else { return };
                let value = self.d[usize::from(r)] as i16;
                if value < 0 || value > bound {
                    self.flag(N, value < 0);
                    self.exception(bus, 6, self.pc);
                }
            }
            What::Link => {
                let Ea::A(r) = i.dst else { return };
                self.push(bus, 4, self.a[usize::from(r)]);
                self.a[usize::from(r)] = self.a[7];
                self.a[7] = self.a[7].wrapping_add(i.n as u16 as i16 as u32);
            }
            What::Unlk => {
                let Ea::A(r) = i.dst else { return };
                self.a[7] = self.a[usize::from(r)];
                self.a[usize::from(r)] = self.pop(bus, 4);
            }
            What::Exg => {
                let (one, other) = (self.locate(i.dst, 4), self.locate(i.src, 4));
                let (a, b) = (self.load(bus, &one, 4), self.load(bus, &other, 4));
                self.store(bus, &one, 4, b);
                self.store(bus, &other, 4, a);
            }
            What::Save => {
                let step = u32::from(size);
                if let Ea::Pre(r) = i.src {
                    let mut at = self.a[usize::from(r)];
                    for n in (0..16).filter(|n| i.n >> n & 1 != 0) {
                        at = at.wrapping_sub(step);
                        let value = *self.register(15 - n);
                        self.write(bus, at, size, value);
                    }
                    self.a[usize::from(r)] = at;
                } else {
                    let mut at = self.address(i.src);
                    for n in (0..16).filter(|n| i.n >> n & 1 != 0) {
                        let value = *self.register(n);
                        self.write(bus, at, size, value);
                        at = at.wrapping_add(step);
                    }
                }
            }
            What::Load => {
                let mut at = match i.src {
                    Ea::Post(r) => self.a[usize::from(r)],
                    src => self.address(src),
                };
                for n in (0..16).filter(|n| i.n >> n & 1 != 0) {
                    *self.register(n) = extend(self.read(bus, at, size), size);
                    at = at.wrapping_add(size.into());
                }
                if let Ea::Post(r) = i.src {
                    self.a[usize::from(r)] = at;
                }
            }
            What::Mulu | What::Muls | What::Divu | What::Divs => {
                let by = self.value(bus, i.src, 2);
                let Ea::D(r) = i.dst else { return };
                let r = usize::from(r);
                let was = self.d[r];
                self.cycles += if matches!(i.what, What::Mulu | What::Muls) { 50 } else { 130 };
                match i.what {
                    What::Mulu => self.d[r] = (was & 0xffff) * by,
                    What::Muls => self.d[r] = (i32::from(was as i16) * i32::from(by as i16)) as u32,
                    _ if by == 0 => return self.exception(bus, 5, self.pc),
                    what => {
                        let (quotient, rest, fits) = if what == What::Divu {
                            (was / by, was % by, was / by <= 0xffff)
                        } else {
                            let (a, b) = (i64::from(was as i32), i64::from(by as i16));
                            ((a / b) as u32, (a % b) as u32, i16::try_from(a / b).is_ok())
                        };
                        if !fits {
                            self.flag(V | N, true);
                            return self.flag(C, false);
                        }
                        self.d[r] = (rest & 0xffff) << 16 | quotient & 0xffff;
                        return self.told(quotient, 2);
                    }
                }
                self.told(self.d[r], 4);
            }
            What::ToCcr => {
                let value = self.value(bus, i.src, 2) as u16;
                self.sr = self.sr & !ALL | value & ALL;
            }
            What::ToSr => {
                let value = self.value(bus, i.src, 2) as u16;
                self.set_sr(value);
            }
            What::FromSr => {
                let to = self.locate(i.dst, 2);
                self.store(bus, &to, 2, self.sr.into());
            }
            What::CcrOp | What::SrOp => {
                let Ea::Imm(value) = i.src else { return };
                let value = value as u16;
                let new = match i.n {
                    0 => self.sr | value,
                    1 => self.sr & (value | if i.what == What::CcrOp { 0xff00 } else { 0 }),
                    _ => self.sr ^ value,
                };
                if i.what == What::CcrOp { self.sr = self.sr & !ALL | new & ALL } else { self.set_sr(new) }
            }
            What::Usp => {
                let Ea::A(r) = i.dst else { return };
                if i.n == 0 { self.other = self.a[usize::from(r)] } else { self.a[usize::from(r)] = self.other }
            }
            What::Stop => {
                self.set_sr(i.n as u16);
                self.stopped = true;
            }
            What::Reset | What::Nop => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_register_is_told_of_wherever_the_statement_is() {
        // An address that is near the instruction and far from anywhere else.
        assert_eq!(table().tells("", "D1b = M8(0x0000c95e + S16(D0w))"), Some("D1b"));
        assert_eq!(table().tells("", "A1 = 0x0000db36"), None);
    }

    #[test]
    fn what_a_68000_runs_and_no_assembler_writes_is_run_and_kept() {
        // A byte with more above it, and the bits that a later processor scales by.
        for bytes in [[0x10u8, 0x3c, 0xff, 0x80], [0x10, 0x30, 0x12, 0x04]] {
            assert!(M68k.read(&bytes, 0x4000, 0, 0).is_none());
            let mut word = |at: usize| bytes.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
            assert!(decode(0x1000 | u16::from(bytes[1]), 0x4000, &mut word).is_some_and(|i| i.loose && i.len == 4));
        }
    }

    #[test]
    fn every_instruction_reads_back() {
        let table = table();
        let shapes = M68k.shapes();
        assert!(shapes.len() > 3000, "{}", shapes.len());
        for (mut bytes, _) in shapes {
            // Another register in every place one can be.
            if bytes[0] >> 4 != 6 && !(bytes[0] == 0x4e && bytes[1] < 0x80) && bytes[0] >> 4 != 7 {
                let before = M68k.read(&bytes, 0x4000, 0, 0).map(|i| key(REGISTERS, &i.text).0);
                bytes[1] |= 3;
                if M68k.read(&bytes, 0x4000, 0, 0).map(|i| key(REGISTERS, &i.text).0) != before {
                    bytes[1] &= !3;
                }
            }
            for live in M68k.lives() {
                let Some(insn) = table.isa.read(&bytes, 0x4000, 0, *live) else { continue };
                let made = table.make("", insn.flow, insn.cond.as_deref(), &insn.text, insn.target, 0x4000);
                assert!(made.iter().any(|m| m.bytes == bytes[..insn.len]), "{bytes:02x?} {insn:?} {made:?}");
            }
        }
    }
}
