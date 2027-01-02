//! PowerPC, big-endian, of 32 and of 64 bits, as the consoles have it. `ra-asm-ppc` has no table
//! of rows to read the other way, so the rows are here: a name, the word's fixed bits, and what
//! each operand is and where in the word it goes.
//!
//! The syntax is the one `ra-asm-ppc` prints: a register is its number (`addi 3, 1, 8`), memory
//! is `8(1)`, a branch's operand is the address it goes to. A register may also be written with
//! its letter: `r3`, `f1`, `v2`, `cr7`, each with a `%` before it or without, and `sp` and `rtoc`
//! for registers one and two. A bit of the condition register is its number, or `eq`, or
//! `4*cr7+eq`. A 16-bit operand may be a half of an address: `name@ha`, `name@h`, `name@l`, with
//! `name+8@l` and `(name+8)@l` for a sum. On a 64-bit machine it may be a distance from the table
//! of contents in `r2` (`name@toc`, `name@toc@ha`, `name@toc@l`), or from where the register of a
//! thread's own data points (`name@tprel`, `name@tprel@ha`, `name@tprel@l`).
//!
//! A name may end in `.` where the instruction has a form that records in the condition
//! register, and in `o` before it where it has one that records an overflow.
//!
//! What is here:
//!
//! - the integer machine, the loads and stores (by displacement, by index, with update, byte
//!   reversed, of strings and of several registers), the compares and the traps;
//! - the branches, by their options (`bc`, `bclr`, `bcctr`) and by name: `b`, `bl`, `blr`, `bctr`,
//!   `beq`, `bne`, `blt`, `bge`, `bgt`, `ble`, `bso`, `bns` and their other names, `bt`, `bf`,
//!   `bdnz`, `bdz`, `bdnzt` and its kin, each with `l`, `a`, `lr` and `ctr` after it where the
//!   machine has the form;
//! - the condition register's logic, and the moves to and from the special registers, the
//!   machine state register and the segment registers, the cache and the translation buffer;
//! - the floating-point unit;
//! - the simplified names: `li`, `lis`, `la`, `mr`, `not`, `nop`, `sub`, `subi`, `cmpwi` and its
//!   kin, `slwi`, `srwi`, `clrlwi`, `rotlwi`, `extrwi`, `insrwi` and theirs of 64 bits, `mflr`,
//!   `mtctr` and the other named special registers, `crset`, `crclr`, `trap`, `twlti`;
//! - the doubleword instructions of a 64-bit processor ([`Ppc::doubleword`]);
//! - the paired singles of the processor two Nintendo consoles share ([`Ppc::paired`]);
//! - `AltiVec` ([`Ppc::vector`]).
//!
//! A `+` or a `-` after the name of a branch on a condition or on the count says that it will be
//! taken or will not (`bne-`, `bdnz+`, `beqlr+`), on the 64-bit processors alone.
//!
//! What is absent: that on the 32-bit processors, whose one bit for it means the other thing in a
//! branch back, and in the branches on both a condition and the count; the data stream touches (`dst` and its kin); the 128-register
//! vector unit of the Xbox 360; the decimal and the later vector units.
//!
//! What is checked and what is not. The words of the integer machine, of the branches and of the
//! floating-point unit are held to `ra-asm-ppc`'s disassembler in both directions. These are
//! from the processors' public manuals and no decoder here reads them back: the paired singles,
//! `AltiVec`, the condition register's logic and `mcrf`, `mtcrf`, `mtocrf`, `mcrxr`, the traps,
//! `sc`'s neighbours `rfi` and `rfid`, `mfmsr`, `mtmsr`, `mtmsrd`, `mfspr` and `mtspr` of any
//! register but `xer`, `lr` and `ctr`, `mftb`, the segment registers, the cache and translation
//! buffer instructions, `sync`, `isync`, `eieio`, the byte-reversed and the string loads and
//! stores, `lwarx`, `ldarx`, `stwcx.`, `stdcx.`, `eciwx`, `ecowx`, `fsqrt`, `fsqrts`, `fres`,
//! `frsqrte`, `mffs`, `mtfsf`, `mtfsfi`, `mtfsb0`, `mtfsb1` and `mcrfs`.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

use crate::Error;
use crate::reloc::{Fixup, RelocKind};
use crate::text::{self, Expr};

/// A PowerPC processor, by what it has beside the 32-bit machine they all have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ppc {
    /// The doubleword instructions of a 64-bit processor: `ld`, `std`, `rldicl`, `mulld`.
    pub doubleword: bool,
    /// The paired singles of the processors with quantization registers: `psq_l`, `ps_madd`.
    pub paired: bool,
    /// `AltiVec`: `lvx`, `vaddubm`, `vperm`.
    pub vector: bool,
}

/// The part of the machine a row belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Set {
    Base,
    Double,
    Paired,
    Vector,
}

impl Ppc {
    fn has(self, set: Set) -> bool {
        match set {
            Set::Base => true,
            Set::Double => self.doubleword,
            Set::Paired => self.paired,
            Set::Vector => self.vector,
        }
    }
}

/// What an operand is and where it goes. A number beside a kind is the field's lowest bit,
/// counted from the word's lowest.
#[derive(Clone, Copy)]
enum A {
    /// A general register.
    G(u8),
    /// A floating-point register.
    F(u8),
    /// A vector register.
    V(u8),
    /// A field of the condition register, three bits.
    Crf(u8),
    /// A bit of the condition register, five bits.
    Bit(u8),
    /// A number without a sign, of so many bits.
    U(u8, u8),
    /// A number with a sign, of so many bits.
    S(u8, u8),
    /// The low 16 bits, with a sign.
    Si,
    /// The low 16 bits, without a sign.
    Ui,
    /// The low 16 bits, written either way: what `addis` shifts up.
    Wi,
    /// `d(ra)`: a signed 16-bit displacement and its base.
    Mem,
    /// `d(ra)` where the displacement is a multiple of four and the word's low two bits are not its.
    MemDs,
    /// `d(ra)` with a signed 12-bit displacement.
    MemQ,
    /// A special register's number, its two halves the other way round.
    Spr,
    /// A shift of six bits: the low five at bit 11, the sixth at bit 1.
    Sh6,
    /// A mask's end of six bits: the low five at bit 6, the sixth at bit 5.
    Mb6,
}

use A::{Bit, Crf, F, G, Mb6, Mem, MemDs, MemQ, S, Sh6, Si, Spr, U, Ui, V, Wi};

/// A part of the word an operand fills after the fields have made it: what a relocation would.
type Late = Option<(RelocKind, Expr)>;

fn bad(operand: &str) -> Error {
    Error::Operands(operand.to_owned())
}

/// The number after one of `prefixes` or after none, below `count`, with a `%` before it or not.
fn numbered(text: &str, prefixes: &[&str], count: u32) -> Option<u32> {
    let text = text.strip_prefix('%').unwrap_or(text);
    prefixes.iter().chain(&[""]).find_map(|prefix| {
        let digits = text.strip_prefix(prefix)?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u32>().ok().filter(|&n| n < count)
    })
}

fn general(text: &str) -> Option<u32> {
    numbered(text, &["r"], 32).or(match text {
        "sp" => Some(1),
        "rtoc" => Some(2),
        _ => None,
    })
}

/// A bit of the condition register: its number, its name in the first field, or `4*cr<n>+name`.
fn condition_bit(text: &str) -> Option<u32> {
    let of = |name: &str| match name {
        "lt" => Some(0),
        "gt" => Some(1),
        "eq" => Some(2),
        "so" | "un" => Some(3),
        _ => None,
    };
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some((field, bit)) = text.split_once('+') {
        let field = field.strip_prefix("4*").or_else(|| field.strip_suffix("*4"))?;
        let field = numbered(field.strip_prefix("cr")?, &[], 8)?;
        return Some(4 * field + of(bit).or_else(|| numbered(bit, &[], 4))?);
    }
    of(&text).or_else(|| numbered(&text, &[], 32))
}

/// A number within `range`.
fn ranged(operand: &str, range: Range<i64>) -> Result<i64, Error> {
    let value = text::number(operand).ok_or_else(|| bad(operand))?;
    if range.contains(&value) { Ok(value) } else { Err(Error::Range(format!("{value} does not fit its field"))) }
}

/// The two parts of `d(ra)`: the displacement, zero when none is written, and the base.
fn memory(operand: &str) -> Result<(&str, &str), Error> {
    let (displacement, base) = operand.strip_suffix(')').and_then(|inner| inner.rsplit_once('(')).ok_or_else(|| bad(operand))?;
    let displacement = displacement.trim();
    Ok((if displacement.is_empty() { "0" } else { displacement }, base.trim()))
}

/// The bits of a 16-bit operand: a number within `range`, or a half of an address, which is left
/// in `late`. `quad` is a displacement whose low two bits are not its own.
fn half(operand: &str, range: Range<i64>, quad: bool, late: &mut Late) -> Result<u32, Error> {
    if let Some((inner, which)) = operand.rsplit_once('@') {
        // `name@toc` counts from the table of contents, alone or with a half after it.
        let (inner, which) = (inner.trim(), which.trim());
        // `name@tprel` does from where a thread's register points.
        let (inner, from, which) = match inner.rsplit_once('@') {
            Some((inner, from @ ("toc" | "tprel"))) => (inner.trim(), from, which),
            None if matches!(which, "toc" | "tprel") => (inner, which, ""),
            _ => (inner, "", which),
        };
        let expr = text::expr(inner).ok_or_else(|| bad(operand))?;
        let kind = match (from, which, quad) {
            ("", "ha", false) => RelocKind::PpcHa16,
            ("", "h", false) => RelocKind::PpcHi16,
            ("", "l", false) => RelocKind::PpcLo16,
            ("", "l", true) => RelocKind::PpcLo16Ds,
            ("toc", "", false) => RelocKind::PpcToc16,
            ("toc", "", true) => RelocKind::PpcToc16Ds,
            ("toc", "ha", false) => RelocKind::PpcTocHa16,
            ("toc", "l", false) => RelocKind::PpcTocLo16,
            ("toc", "l", true) => RelocKind::PpcTocLo16Ds,
            ("tprel", "", false) => RelocKind::PpcThread16,
            ("tprel", "", true) => RelocKind::PpcThread16Ds,
            ("tprel", "ha", false) => RelocKind::PpcThreadHa16,
            ("tprel", "l", false) => RelocKind::PpcThreadLo16,
            ("tprel", "l", true) => RelocKind::PpcThreadLo16Ds,
            _ => return Err(bad(operand)),
        };
        return if late.replace((kind, expr)).is_some() { Err(bad(operand)) } else { Ok(0) };
    }
    match text::expr(operand).ok_or_else(|| bad(operand))? {
        Expr::Num(value) if !range.contains(&value) => Err(Error::Range(format!("{value} does not fit 16 bits"))),
        Expr::Num(value) if quad && value & 3 != 0 => Err(Error::Range(format!("the displacement {value} is no multiple of four"))),
        Expr::Num(value) => Ok(value as u32 & 0xffff),
        Expr::Sym { name, .. } => Err(Error::Symbol(name)),
    }
}

const SIGNED: Range<i64> = -0x8000..0x8000;

impl A {
    /// The bits the operand sets in the word.
    fn bits(self, operand: &str, late: &mut Late) -> Result<u32, Error> {
        let register = |number: Option<u32>, at: u8| number.map(|n| n << at).ok_or_else(|| bad(operand));
        let split = |value: i64, low: u8, high: u8| ((value as u32 & 31) << low) | ((value as u32 >> 5) << high);
        match self {
            G(at) => register(general(operand), at),
            F(at) => register(numbered(operand, &["f", "fr"], 32), at),
            V(at) => register(numbered(operand, &["v", "vr"], 32), at),
            Crf(at) => register(numbered(operand, &["cr"], 8), at),
            Bit(at) => register(condition_bit(operand), at),
            U(at, bits) => Ok((ranged(operand, 0..1 << bits)? as u32) << at),
            S(at, bits) => Ok((ranged(operand, -(1 << (bits - 1))..1 << (bits - 1))? as u32 & ((1 << bits) - 1)) << at),
            Si => half(operand, SIGNED, false, late),
            Ui => half(operand, 0..0x1_0000, false, late),
            Wi => half(operand, -0x8000..0x1_0000, false, late),
            Mem | MemDs | MemQ => {
                let (displacement, base) = memory(operand)?;
                let base = general(base).ok_or_else(|| bad(operand))? << 16;
                Ok(base
                    | match self {
                        MemQ => ranged(displacement, -0x800..0x800)? as u32 & 0xfff,
                        _ => half(displacement, SIGNED, matches!(self, MemDs), late)?,
                    })
            }
            Spr => Ok(split(ranged(operand, 0..1024)?, 16, 11)),
            Sh6 => Ok(split(ranged(operand, 0..64)?, 11, 1)),
            Mb6 => Ok(split(ranged(operand, 0..64)?, 6, 5)),
        }
    }
}

/// An instruction: its name, the bits of its word that are fixed, and its operands in the order
/// they are written.
#[derive(Clone, Copy)]
struct Row {
    bits: u32,
    args: &'static [A],
    set: Set,
    /// The bit a `.` after the name sets, or zero when the instruction has no such form.
    dot: u32,
    /// Whether an `o` after the name sets the overflow enable.
    overflow: bool,
}

impl Row {
    fn encode(&self, dot: bool, overflow: bool, operands: &[&str]) -> Result<(u32, Late), Error> {
        let mut word = self.bits | if dot { self.dot } else { 0 } | if overflow { 1 << 10 } else { 0 };
        let mut late = None;
        for (arg, operand) in self.args.iter().zip(operands) {
            word |= arg.bits(operand, &mut late)?;
        }
        Ok((word, late))
    }
}

/// Rows that differ in their name and their fixed bits alone.
struct Group {
    set: Set,
    dot: u32,
    overflow: bool,
    args: &'static [A],
    rows: &'static [(&'static str, u32)],
}

const fn group(set: Set, args: &'static [A], rows: &'static [(&'static str, u32)]) -> Group {
    Group { set, dot: 0, overflow: false, args, rows }
}

impl Group {
    /// With a form that records in the condition register.
    const fn dot(mut self) -> Group {
        self.dot = 1;
        self
    }

    /// With forms that record an overflow, and in the condition register.
    const fn overflow(mut self) -> Group {
        self.dot = 1;
        self.overflow = true;
        self
    }

    /// A vector compare, whose recording bit is higher in the word.
    const fn record(mut self) -> Group {
        self.dot = 1 << 10;
        self
    }
}

/// A primary opcode.
const fn op(primary: u32) -> u32 {
    primary << 26
}

/// A primary opcode and an extended one above the word's lowest bit.
const fn x(primary: u32, extended: u32) -> u32 {
    (primary << 26) | (extended << 1)
}

/// A vector instruction: primary opcode four and the low eleven bits.
const fn vx(extended: u32) -> u32 {
    (4 << 26) | extended
}

const G_TAB: &[A] = &[G(21), G(16), G(11)];
const G_ASB: &[A] = &[G(16), G(21), G(11)];
const G_TA: &[A] = &[G(21), G(16)];
const G_AS: &[A] = &[G(16), G(21)];
const G_T: &[A] = &[G(21)];
const G_AB: &[A] = &[G(16), G(11)];
const F_XAB: &[A] = &[F(21), G(16), G(11)];
const F_TB: &[A] = &[F(21), F(11)];
const F_TAB: &[A] = &[F(21), F(16), F(11)];
const F_TAC: &[A] = &[F(21), F(16), F(6)];
const F_TACB: &[A] = &[F(21), F(16), F(6), F(11)];
const F_COMPARE: &[A] = &[Crf(23), F(16), F(11)];
const V_XAB: &[A] = &[V(21), G(16), G(11)];
const V_TAB: &[A] = &[V(21), V(16), V(11)];
const V_TB: &[A] = &[V(21), V(11)];
const V_TABC: &[A] = &[V(21), V(16), V(11), V(6)];
const V_TACB: &[A] = &[V(21), V(16), V(6), V(11)];
const V_TBU: &[A] = &[V(21), V(11), U(16, 5)];
const ROTATE: &[A] = &[G(16), G(21), Sh6, Mb6];
const BITS: &[A] = &[Bit(21), Bit(16), Bit(11)];

use Set::{Base, Double, Paired, Vector};

const GROUPS: &[Group] = &[
    // The arithmetic and the logic with an immediate.
    group(Base, &[G(21), G(16), Si], &[("mulli", op(7)), ("subfic", op(8)), ("addic", op(12)), ("addic.", op(13)), ("addi", op(14))]),
    group(Base, &[G(21), G(16), Wi], &[("addis", op(15))]),
    group(Base, &[G(21), Si], &[("li", op(14))]),
    group(Base, &[G(21), Wi], &[("lis", op(15))]),
    group(
        Base,
        &[G(16), G(21), Ui],
        &[("ori", op(24)), ("oris", op(25)), ("xori", op(26)), ("xoris", op(27)), ("andi.", op(28)), ("andis.", op(29))],
    ),
    group(
        Base,
        &[],
        &[
            ("nop", op(24)),
            ("sc", op(17) | 2),
            ("trap", x(31, 4) | (31 << 21)),
            ("rfi", x(19, 50)),
            ("isync", x(19, 150)),
            ("sync", x(31, 598)),
            ("eieio", x(31, 854)),
            ("tlbsync", x(31, 566)),
            ("tlbia", x(31, 370)),
        ],
    ),
    group(Double, &[], &[("rfid", x(19, 18)), ("lwsync", x(31, 598) | (1 << 21)), ("ptesync", x(31, 598) | (2 << 21))]),
    // The compares and the traps.
    group(Base, &[Crf(23), U(21, 1), G(16), Si], &[("cmpi", op(11))]),
    group(Base, &[Crf(23), U(21, 1), G(16), Ui], &[("cmpli", op(10))]),
    group(Base, &[Crf(23), U(21, 1), G(16), G(11)], &[("cmp", x(31, 0)), ("cmpl", x(31, 32))]),
    group(Base, &[U(21, 5), G(16), Si], &[("twi", op(3))]),
    group(Double, &[U(21, 5), G(16), Si], &[("tdi", op(2))]),
    group(Base, &[U(21, 5), G(16), G(11)], &[("tw", x(31, 4))]),
    group(Double, &[U(21, 5), G(16), G(11)], &[("td", x(31, 68))]),
    // The loads and the stores with a displacement.
    group(
        Base,
        &[G(21), Mem],
        &[
            ("lwz", op(32)),
            ("lwzu", op(33)),
            ("lbz", op(34)),
            ("lbzu", op(35)),
            ("stw", op(36)),
            ("stwu", op(37)),
            ("stb", op(38)),
            ("stbu", op(39)),
            ("lhz", op(40)),
            ("lhzu", op(41)),
            ("lha", op(42)),
            ("lhau", op(43)),
            ("sth", op(44)),
            ("sthu", op(45)),
            ("lmw", op(46)),
            ("stmw", op(47)),
        ],
    ),
    group(
        Base,
        &[F(21), Mem],
        &[
            ("lfs", op(48)),
            ("lfsu", op(49)),
            ("lfd", op(50)),
            ("lfdu", op(51)),
            ("stfs", op(52)),
            ("stfsu", op(53)),
            ("stfd", op(54)),
            ("stfdu", op(55)),
        ],
    ),
    group(Double, &[G(21), MemDs], &[("ld", op(58)), ("ldu", op(58) | 1), ("lwa", op(58) | 2), ("std", op(62)), ("stdu", op(62) | 1)]),
    // The rotates.
    group(Base, &[G(16), G(21), U(11, 5), U(6, 5), U(1, 5)], &[("rlwimi", op(20)), ("rlwinm", op(21))]).dot(),
    group(Base, &[G(16), G(21), G(11), U(6, 5), U(1, 5)], &[("rlwnm", op(23))]).dot(),
    group(Double, ROTATE, &[("rldicl", op(30)), ("rldicr", op(30) | 0x4), ("rldic", op(30) | 0x8), ("rldimi", op(30) | 0xc)]).dot(),
    group(Double, &[G(16), G(21), G(11), Mb6], &[("rldcl", op(30) | 0x10), ("rldcr", op(30) | 0x12)]).dot(),
    // The condition register.
    group(Base, &[Crf(23), Crf(18)], &[("mcrf", x(19, 0)), ("mcrfs", x(63, 64))]),
    group(
        Base,
        BITS,
        &[
            ("crnor", x(19, 33)),
            ("crandc", x(19, 129)),
            ("crxor", x(19, 193)),
            ("crnand", x(19, 225)),
            ("crand", x(19, 257)),
            ("creqv", x(19, 289)),
            ("crorc", x(19, 417)),
            ("cror", x(19, 449)),
        ],
    ),
    group(Base, &[Crf(23)], &[("mcrxr", x(31, 512))]),
    group(Base, &[G(21), U(12, 8)], &[("mfocrf", x(31, 19) | (1 << 20))]),
    group(Base, &[U(12, 8), G(21)], &[("mtcrf", x(31, 144)), ("mtocrf", x(31, 144) | (1 << 20))]),
    // The arithmetic of registers.
    group(
        Base,
        G_TAB,
        &[
            ("add", x(31, 266)),
            ("addc", x(31, 10)),
            ("adde", x(31, 138)),
            ("subf", x(31, 40)),
            ("subfc", x(31, 8)),
            ("subfe", x(31, 136)),
            ("mullw", x(31, 235)),
            ("divw", x(31, 491)),
            ("divwu", x(31, 459)),
        ],
    )
    .overflow(),
    group(Double, G_TAB, &[("mulld", x(31, 233)), ("divd", x(31, 489)), ("divdu", x(31, 457))]).overflow(),
    group(Base, G_TAB, &[("mulhw", x(31, 75)), ("mulhwu", x(31, 11))]).dot(),
    group(Double, G_TAB, &[("mulhd", x(31, 73)), ("mulhdu", x(31, 9))]).dot(),
    group(Base, G_TA, &[("neg", x(31, 104)), ("addze", x(31, 202)), ("addme", x(31, 234)), ("subfze", x(31, 200)), ("subfme", x(31, 232))])
        .overflow(),
    // The logic and the shifts, whose first operand is the target.
    group(
        Base,
        G_ASB,
        &[
            ("and", x(31, 28)),
            ("andc", x(31, 60)),
            ("nor", x(31, 124)),
            ("eqv", x(31, 284)),
            ("xor", x(31, 316)),
            ("orc", x(31, 412)),
            ("or", x(31, 444)),
            ("nand", x(31, 476)),
            ("slw", x(31, 24)),
            ("srw", x(31, 536)),
            ("sraw", x(31, 792)),
        ],
    )
    .dot(),
    group(Double, G_ASB, &[("sld", x(31, 27)), ("srd", x(31, 539)), ("srad", x(31, 794))]).dot(),
    group(Base, &[G(16), G(21), U(11, 5)], &[("srawi", x(31, 824))]).dot(),
    group(Double, &[G(16), G(21), Sh6], &[("sradi", x(31, 826))]).dot(),
    group(Base, G_AS, &[("cntlzw", x(31, 26)), ("extsh", x(31, 922)), ("extsb", x(31, 954))]).dot(),
    group(Double, G_AS, &[("cntlzd", x(31, 58)), ("extsw", x(31, 986))]).dot(),
    // The loads and the stores by an index.
    group(
        Base,
        G_TAB,
        &[
            ("lwzx", x(31, 23)),
            ("lwzux", x(31, 55)),
            ("lbzx", x(31, 87)),
            ("lbzux", x(31, 119)),
            ("lhzx", x(31, 279)),
            ("lhzux", x(31, 311)),
            ("lhax", x(31, 343)),
            ("lhaux", x(31, 375)),
            ("stwx", x(31, 151)),
            ("stwux", x(31, 183)),
            ("stbx", x(31, 215)),
            ("stbux", x(31, 247)),
            ("sthx", x(31, 407)),
            ("sthux", x(31, 439)),
            ("lhbrx", x(31, 790)),
            ("lwbrx", x(31, 534)),
            ("sthbrx", x(31, 918)),
            ("stwbrx", x(31, 662)),
            ("lswx", x(31, 533)),
            ("stswx", x(31, 661)),
            ("lwarx", x(31, 20)),
            ("stwcx.", x(31, 150) | 1),
            ("eciwx", x(31, 310)),
            ("ecowx", x(31, 438)),
        ],
    ),
    group(
        Double,
        G_TAB,
        &[
            ("ldx", x(31, 21)),
            ("ldux", x(31, 53)),
            ("lwax", x(31, 341)),
            ("lwaux", x(31, 373)),
            ("stdx", x(31, 149)),
            ("stdux", x(31, 181)),
            ("ldarx", x(31, 84)),
            ("stdcx.", x(31, 214) | 1),
            ("ldbrx", x(31, 532)),
            ("stdbrx", x(31, 660)),
        ],
    ),
    group(Base, &[G(21), G(16), U(11, 5)], &[("lswi", x(31, 597)), ("stswi", x(31, 725))]),
    group(
        Base,
        F_XAB,
        &[
            ("lfsx", x(31, 535)),
            ("lfsux", x(31, 567)),
            ("lfdx", x(31, 599)),
            ("lfdux", x(31, 631)),
            ("stfsx", x(31, 663)),
            ("stfsux", x(31, 695)),
            ("stfdx", x(31, 727)),
            ("stfdux", x(31, 759)),
            ("stfiwx", x(31, 983)),
        ],
    ),
    // The caches, the translation buffer and the registers of the system.
    group(
        Base,
        G_AB,
        &[
            ("dcbst", x(31, 54)),
            ("dcbf", x(31, 86)),
            ("dcbtst", x(31, 246)),
            ("dcbt", x(31, 278)),
            ("dcbi", x(31, 470)),
            ("icbi", x(31, 982)),
            ("dcbz", x(31, 1014)),
        ],
    ),
    group(Base, &[G(11)], &[("tlbie", x(31, 306))]),
    group(Base, G_T, &[("mfcr", x(31, 19)), ("mfmsr", x(31, 83)), ("mtmsr", x(31, 146))]),
    group(Double, G_T, &[("mtmsrd", x(31, 178))]),
    group(Base, &[G(21), Spr], &[("mfspr", x(31, 339)), ("mftb", x(31, 371))]),
    group(Base, &[Spr, G(21)], &[("mtspr", x(31, 467))]),
    group(Base, &[G(21), U(16, 4)], &[("mfsr", x(31, 595))]),
    group(Base, &[U(16, 4), G(21)], &[("mtsr", x(31, 210))]),
    group(Base, &[G(21), G(11)], &[("mfsrin", x(31, 659)), ("mtsrin", x(31, 242))]),
    // The floating-point unit.
    group(Base, F_COMPARE, &[("fcmpu", x(63, 0)), ("fcmpo", x(63, 32))]),
    group(
        Base,
        F_TB,
        &[
            ("frsp", x(63, 12)),
            ("fctiw", x(63, 14)),
            ("fctiwz", x(63, 15)),
            ("fneg", x(63, 40)),
            ("fmr", x(63, 72)),
            ("fnabs", x(63, 136)),
            ("fabs", x(63, 264)),
            ("fsqrt", x(63, 22)),
            ("frsqrte", x(63, 26)),
            ("fsqrts", x(59, 22)),
            ("fres", x(59, 24)),
        ],
    )
    .dot(),
    group(Double, F_TB, &[("fctid", x(63, 814)), ("fctidz", x(63, 815)), ("fcfid", x(63, 846))]).dot(),
    group(
        Base,
        F_TAB,
        &[("fdiv", x(63, 18)), ("fsub", x(63, 20)), ("fadd", x(63, 21)), ("fdivs", x(59, 18)), ("fsubs", x(59, 20)), ("fadds", x(59, 21))],
    )
    .dot(),
    group(Base, F_TAC, &[("fmul", x(63, 25)), ("fmuls", x(59, 25))]).dot(),
    group(
        Base,
        F_TACB,
        &[
            ("fsel", x(63, 23)),
            ("fmsub", x(63, 28)),
            ("fmadd", x(63, 29)),
            ("fnmsub", x(63, 30)),
            ("fnmadd", x(63, 31)),
            ("fmsubs", x(59, 28)),
            ("fmadds", x(59, 29)),
            ("fnmsubs", x(59, 30)),
            ("fnmadds", x(59, 31)),
        ],
    )
    .dot(),
    group(Base, &[F(21)], &[("mffs", x(63, 583))]).dot(),
    group(Base, &[U(17, 8), F(11)], &[("mtfsf", x(63, 711))]).dot(),
    group(Base, &[Crf(23), U(12, 4)], &[("mtfsfi", x(63, 134))]).dot(),
    group(Base, &[U(21, 5)], &[("mtfsb1", x(63, 38)), ("mtfsb0", x(63, 70))]).dot(),
    // The paired singles. A quantized load or store names, after its memory, whether it is of
    // one single and which of the quantization registers says the form.
    group(Paired, &[F(21), MemQ, U(15, 1), U(12, 3)], &[("psq_l", op(56)), ("psq_lu", op(57)), ("psq_st", op(60)), ("psq_stu", op(61))]),
    group(
        Paired,
        &[F(21), G(16), G(11), U(10, 1), U(7, 3)],
        &[("psq_lx", x(4, 6)), ("psq_stx", x(4, 7)), ("psq_lux", x(4, 38)), ("psq_stux", x(4, 39))],
    ),
    group(Paired, F_COMPARE, &[("ps_cmpu0", x(4, 0)), ("ps_cmpo0", x(4, 32)), ("ps_cmpu1", x(4, 64)), ("ps_cmpo1", x(4, 96))]),
    group(
        Paired,
        F_TB,
        &[
            ("ps_neg", x(4, 40)),
            ("ps_mr", x(4, 72)),
            ("ps_nabs", x(4, 136)),
            ("ps_abs", x(4, 264)),
            ("ps_res", x(4, 24)),
            ("ps_rsqrte", x(4, 26)),
        ],
    )
    .dot(),
    group(
        Paired,
        F_TAB,
        &[
            ("ps_div", x(4, 18)),
            ("ps_sub", x(4, 20)),
            ("ps_add", x(4, 21)),
            ("ps_merge00", x(4, 528)),
            ("ps_merge01", x(4, 560)),
            ("ps_merge10", x(4, 592)),
            ("ps_merge11", x(4, 624)),
        ],
    )
    .dot(),
    group(Paired, F_TAC, &[("ps_muls0", x(4, 12)), ("ps_muls1", x(4, 13)), ("ps_mul", x(4, 25))]).dot(),
    group(
        Paired,
        F_TACB,
        &[
            ("ps_sum0", x(4, 10)),
            ("ps_sum1", x(4, 11)),
            ("ps_madds0", x(4, 14)),
            ("ps_madds1", x(4, 15)),
            ("ps_sel", x(4, 23)),
            ("ps_msub", x(4, 28)),
            ("ps_madd", x(4, 29)),
            ("ps_nmsub", x(4, 30)),
            ("ps_nmadd", x(4, 31)),
        ],
    )
    .dot(),
    group(Paired, G_AB, &[("dcbz_l", x(4, 1014))]),
    // AltiVec.
    group(
        Vector,
        V_XAB,
        &[
            ("lvsl", x(31, 6)),
            ("lvsr", x(31, 38)),
            ("lvebx", x(31, 7)),
            ("lvehx", x(31, 39)),
            ("lvewx", x(31, 71)),
            ("lvx", x(31, 103)),
            ("lvxl", x(31, 359)),
            ("stvebx", x(31, 135)),
            ("stvehx", x(31, 167)),
            ("stvewx", x(31, 199)),
            ("stvx", x(31, 231)),
            ("stvxl", x(31, 487)),
        ],
    ),
    group(
        Vector,
        V_TAB,
        &[
            ("vaddubm", vx(0)),
            ("vadduhm", vx(64)),
            ("vadduwm", vx(128)),
            ("vaddcuw", vx(384)),
            ("vaddubs", vx(512)),
            ("vadduhs", vx(576)),
            ("vadduws", vx(640)),
            ("vaddsbs", vx(768)),
            ("vaddshs", vx(832)),
            ("vaddsws", vx(896)),
            ("vsububm", vx(1024)),
            ("vsubuhm", vx(1088)),
            ("vsubuwm", vx(1152)),
            ("vsubcuw", vx(1408)),
            ("vsububs", vx(1536)),
            ("vsubuhs", vx(1600)),
            ("vsubuws", vx(1664)),
            ("vsubsbs", vx(1792)),
            ("vsubshs", vx(1856)),
            ("vsubsws", vx(1920)),
            ("vmaxub", vx(2)),
            ("vmaxuh", vx(66)),
            ("vmaxuw", vx(130)),
            ("vmaxsb", vx(258)),
            ("vmaxsh", vx(322)),
            ("vmaxsw", vx(386)),
            ("vminub", vx(514)),
            ("vminuh", vx(578)),
            ("vminuw", vx(642)),
            ("vminsb", vx(770)),
            ("vminsh", vx(834)),
            ("vminsw", vx(898)),
            ("vavgub", vx(1026)),
            ("vavguh", vx(1090)),
            ("vavguw", vx(1154)),
            ("vavgsb", vx(1282)),
            ("vavgsh", vx(1346)),
            ("vavgsw", vx(1410)),
            ("vrlb", vx(4)),
            ("vrlh", vx(68)),
            ("vrlw", vx(132)),
            ("vslb", vx(260)),
            ("vslh", vx(324)),
            ("vslw", vx(388)),
            ("vsl", vx(452)),
            ("vsrb", vx(516)),
            ("vsrh", vx(580)),
            ("vsrw", vx(644)),
            ("vsr", vx(708)),
            ("vsrab", vx(772)),
            ("vsrah", vx(836)),
            ("vsraw", vx(900)),
            ("vand", vx(1028)),
            ("vandc", vx(1092)),
            ("vor", vx(1156)),
            ("vxor", vx(1220)),
            ("vnor", vx(1284)),
            ("vmuloub", vx(8)),
            ("vmulouh", vx(72)),
            ("vmulosb", vx(264)),
            ("vmulosh", vx(328)),
            ("vmuleub", vx(520)),
            ("vmuleuh", vx(584)),
            ("vmulesb", vx(776)),
            ("vmulesh", vx(840)),
            ("vsum4ubs", vx(1544)),
            ("vsum4sbs", vx(1800)),
            ("vsum4shs", vx(1608)),
            ("vsum2sws", vx(1672)),
            ("vsumsws", vx(1928)),
            ("vmrghb", vx(12)),
            ("vmrghh", vx(76)),
            ("vmrghw", vx(140)),
            ("vmrglb", vx(268)),
            ("vmrglh", vx(332)),
            ("vmrglw", vx(396)),
            ("vslo", vx(1036)),
            ("vsro", vx(1100)),
            ("vpkuhum", vx(14)),
            ("vpkuwum", vx(78)),
            ("vpkuhus", vx(142)),
            ("vpkuwus", vx(206)),
            ("vpkshus", vx(270)),
            ("vpkswus", vx(334)),
            ("vpkshss", vx(398)),
            ("vpkswss", vx(462)),
            ("vpkpx", vx(782)),
            ("vaddfp", vx(10)),
            ("vsubfp", vx(74)),
            ("vmaxfp", vx(1034)),
            ("vminfp", vx(1098)),
        ],
    ),
    group(
        Vector,
        V_TAB,
        &[
            ("vcmpequb", vx(6)),
            ("vcmpequh", vx(70)),
            ("vcmpequw", vx(134)),
            ("vcmpeqfp", vx(198)),
            ("vcmpgefp", vx(454)),
            ("vcmpgtub", vx(518)),
            ("vcmpgtuh", vx(582)),
            ("vcmpgtuw", vx(646)),
            ("vcmpgtfp", vx(710)),
            ("vcmpgtsb", vx(774)),
            ("vcmpgtsh", vx(838)),
            ("vcmpgtsw", vx(902)),
            ("vcmpbfp", vx(966)),
        ],
    )
    .record(),
    group(
        Vector,
        V_TB,
        &[
            ("vupkhsb", vx(526)),
            ("vupkhsh", vx(590)),
            ("vupklsb", vx(654)),
            ("vupklsh", vx(718)),
            ("vupkhpx", vx(846)),
            ("vupklpx", vx(974)),
            ("vrefp", vx(266)),
            ("vrsqrtefp", vx(330)),
            ("vexptefp", vx(394)),
            ("vlogefp", vx(458)),
            ("vrfin", vx(522)),
            ("vrfiz", vx(586)),
            ("vrfip", vx(650)),
            ("vrfim", vx(714)),
        ],
    ),
    group(
        Vector,
        V_TBU,
        &[
            ("vspltb", vx(524)),
            ("vsplth", vx(588)),
            ("vspltw", vx(652)),
            ("vcfux", vx(778)),
            ("vcfsx", vx(842)),
            ("vctuxs", vx(906)),
            ("vctsxs", vx(970)),
        ],
    ),
    group(Vector, &[V(21), S(16, 5)], &[("vspltisb", vx(780)), ("vspltish", vx(844)), ("vspltisw", vx(908))]),
    group(Vector, &[V(21)], &[("mfvscr", vx(1540))]),
    group(Vector, &[V(11)], &[("mtvscr", vx(1604))]),
    group(
        Vector,
        V_TABC,
        &[
            ("vmhaddshs", vx(32)),
            ("vmhraddshs", vx(33)),
            ("vmladduhm", vx(34)),
            ("vmsumubm", vx(36)),
            ("vmsummbm", vx(37)),
            ("vmsumuhm", vx(38)),
            ("vmsumuhs", vx(39)),
            ("vmsumshm", vx(40)),
            ("vmsumshs", vx(41)),
            ("vsel", vx(42)),
            ("vperm", vx(43)),
        ],
    ),
    group(Vector, &[V(21), V(16), V(11), U(6, 4)], &[("vsldoi", vx(44))]),
    group(Vector, V_TACB, &[("vmaddfp", vx(46)), ("vnmsubfp", vx(47))]),
];

/// The rows by name.
static ROWS: LazyLock<HashMap<&'static str, Row>> = LazyLock::new(|| {
    let mut rows = HashMap::new();
    for group in GROUPS {
        for &(name, bits) in group.rows {
            let row = Row { bits, args: group.args, set: group.set, dot: group.dot, overflow: group.overflow };
            assert!(rows.insert(name, row).is_none(), "two PowerPC rows are named `{name}`");
        }
    }
    rows
});

/// The special registers `mf<name>` and `mt<name>` move.
const SPECIAL: &[(&str, u32)] = &[
    ("xer", 1),
    ("lr", 8),
    ("ctr", 9),
    ("dsisr", 18),
    ("dar", 19),
    ("dec", 22),
    ("sdr1", 25),
    ("srr0", 26),
    ("srr1", 27),
    ("vrsave", 256),
    ("sprg0", 272),
    ("sprg1", 273),
    ("sprg2", 274),
    ("sprg3", 275),
    ("ear", 282),
    ("tbl", 284),
    ("tbu", 285),
    ("pvr", 287),
];

/// What a trap's name says it traps on.
fn trap_condition(name: &str) -> Option<u32> {
    Some(match name {
        "lt" => 16,
        "le" | "ng" => 20,
        "eq" => 4,
        "ge" | "nl" => 12,
        "gt" => 8,
        "ne" => 24,
        "llt" => 2,
        "lle" | "lng" => 6,
        "lge" | "lnl" => 5,
        "lgt" => 1,
        _ => return None,
    })
}

/// A simplified name as the row it stands for and that row's operands, or `None` when the name
/// is no simplified one.
// Every arm ends in the same `to!`, and an operand is a letter of the manual's: `a`, `s`, `n`, `b`.
#[allow(clippy::bind_instead_of_map, clippy::many_single_char_names)]
fn rewrite(ppc: Ppc, name: &str, o: &[&str]) -> Result<Option<(&'static str, Vec<String>)>, Error> {
    let wrong = || Error::Operands(o.join(", "));
    let number = |text: &str| text::number(text).ok_or_else(|| bad(text));
    macro_rules! to {
        ($name:expr, $($operand:expr),*) => {
            Ok(Some(($name, vec![$($operand.to_string()),*])))
        };
    }
    // A register, a register and a number.
    let three = || match *o {
        [a, s, n] => Ok((a, s, number(n)?)),
        _ => Err(wrong()),
    };
    // A register, a register, a count of bits and the bit they start at.
    let four = || match *o {
        [a, s, n, b] => Ok((a, s, number(n)?, number(b)?)),
        _ => Err(wrong()),
    };
    match name {
        "mr" | "not" | "vmr" | "vnot" | "crmove" | "crnot" => {
            let &[a, s] = o else { return Err(wrong()) };
            let real = match name {
                "mr" => "or",
                "not" => "nor",
                "vmr" => "vor",
                "vnot" => "vnor",
                "crmove" => "cror",
                _ => "crnor",
            };
            to!(real, a, s, s)
        }
        "crset" | "crclr" => {
            let &[bit] = o else { return Err(wrong()) };
            to!(if name == "crset" { "creqv" } else { "crxor" }, bit, bit, bit)
        }
        "sub" | "subc" => {
            let &[t, a, b] = o else { return Err(wrong()) };
            to!(if name == "sub" { "subf" } else { "subfc" }, t, b, a)
        }
        "la" => {
            let &[t, place] = o else { return Err(wrong()) };
            let (displacement, base) = memory(place)?;
            to!("addi", t, base, displacement)
        }
        "subi" | "subis" | "subic" | "subic." => {
            let (t, a, value) = three()?;
            let real = match name {
                "subi" => "addi",
                "subis" => "addis",
                "subic" => "addic",
                _ => "addic.",
            };
            to!(real, t, a, -value)
        }
        "cmpwi" | "cmpdi" | "cmplwi" | "cmpldi" | "cmpw" | "cmpd" | "cmplw" | "cmpld" => {
            let (field, a, b) = match *o {
                [a, b] => ("0", a, b),
                [field, a, b] => (field, a, b),
                _ => return Err(wrong()),
            };
            let double = name.contains('d');
            if double && !ppc.doubleword {
                return Ok(None);
            }
            let real = match name {
                "cmpwi" | "cmpdi" => "cmpi",
                "cmplwi" | "cmpldi" => "cmpli",
                "cmpw" | "cmpd" => "cmp",
                _ => "cmpl",
            };
            to!(real, field, u8::from(double), a, b)
        }
        // The rotates of a word that are shifts, clears, extractions and insertions.
        "slwi" => three().and_then(|(a, s, n)| to!("rlwinm", a, s, n, 0, 31 - n)),
        "srwi" => three().and_then(|(a, s, n)| to!("rlwinm", a, s, (32 - n).rem_euclid(32), n, 31)),
        "clrlwi" => three().and_then(|(a, s, n)| to!("rlwinm", a, s, 0, n, 31)),
        "clrrwi" => three().and_then(|(a, s, n)| to!("rlwinm", a, s, 0, 0, 31 - n)),
        "rotlwi" => three().and_then(|(a, s, n)| to!("rlwinm", a, s, n, 0, 31)),
        "rotrwi" => three().and_then(|(a, s, n)| to!("rlwinm", a, s, (32 - n).rem_euclid(32), 0, 31)),
        "rotlw" => {
            let &[a, s, b] = o else { return Err(wrong()) };
            to!("rlwnm", a, s, b, 0, 31)
        }
        "extlwi" => four().and_then(|(a, s, n, b)| to!("rlwinm", a, s, b, 0, n - 1)),
        "extrwi" => four().and_then(|(a, s, n, b)| to!("rlwinm", a, s, (b + n).rem_euclid(32), 32 - n, 31)),
        "inslwi" => four().and_then(|(a, s, n, b)| to!("rlwimi", a, s, (32 - b).rem_euclid(32), b, b + n - 1)),
        "insrwi" => four().and_then(|(a, s, n, b)| to!("rlwimi", a, s, (32 - (b + n)).rem_euclid(32), b, b + n - 1)),
        "clrlslwi" => four().and_then(|(a, s, b, n)| to!("rlwinm", a, s, n, b - n, 31 - n)),
        // The same of a doubleword.
        "sldi" => three().and_then(|(a, s, n)| to!("rldicr", a, s, n, 63 - n)),
        "srdi" => three().and_then(|(a, s, n)| to!("rldicl", a, s, (64 - n).rem_euclid(64), n)),
        "clrldi" => three().and_then(|(a, s, n)| to!("rldicl", a, s, 0, n)),
        "clrrdi" => three().and_then(|(a, s, n)| to!("rldicr", a, s, 0, 63 - n)),
        "rotldi" => three().and_then(|(a, s, n)| to!("rldicl", a, s, n, 0)),
        "rotrdi" => three().and_then(|(a, s, n)| to!("rldicl", a, s, (64 - n).rem_euclid(64), 0)),
        "rotld" => {
            let &[a, s, b] = o else { return Err(wrong()) };
            to!("rldcl", a, s, b, 0)
        }
        "extldi" => four().and_then(|(a, s, n, b)| to!("rldicr", a, s, b, n - 1)),
        "extrdi" => four().and_then(|(a, s, n, b)| to!("rldicl", a, s, (b + n).rem_euclid(64), 64 - n)),
        "insrdi" => four().and_then(|(a, s, n, b)| to!("rldimi", a, s, (64 - (b + n)).rem_euclid(64), b)),
        "mtcr" => {
            let &[s] = o else { return Err(wrong()) };
            to!("mtcrf", 255, s)
        }
        "mftb" | "mftbu" => {
            let &[t] = o else { return Err(wrong()) };
            to!("mftb", t, if name == "mftb" { 268 } else { 269 })
        }
        _ => {
            if let Some((to, register)) = name.split_at_checked(2).filter(|(way, _)| matches!(*way, "mf" | "mt"))
                && let Some(&(_, number)) = SPECIAL.iter().find(|(special, _)| *special == register)
            {
                let &[general] = o else { return Err(wrong()) };
                return if to == "mf" { to!("mfspr", general, number) } else { to!("mtspr", number, general) };
            }
            if let Some((width, rest)) = name.split_at_checked(2).filter(|(width, _)| matches!(*width, "tw" | "td")) {
                let (condition, immediate) = rest.strip_suffix('i').map_or((rest, false), |condition| (condition, true));
                if let Some(code) = trap_condition(condition) {
                    let &[a, b] = o else { return Err(wrong()) };
                    let real = match (width, immediate) {
                        ("tw", false) => "tw",
                        ("tw", true) => "twi",
                        (_, false) => "td",
                        _ => "tdi",
                    };
                    return to!(real, code, a, b);
                }
            }
            Ok(None)
        }
    }
}

/// What a branch's name says of the condition, before what says where it goes.
#[derive(Clone, Copy)]
enum Root {
    /// `b`: no condition.
    Always,
    /// `bc`: the options and the bit are the first two operands.
    Options,
    /// The options are the name's; the bit is the first operand.
    OnBit(u32),
    /// The options are the name's and test no bit.
    Count(u32),
    /// The options and the bit within a field are the name's; the field is an operand, or the first.
    Named(u32, u32),
}

const ROOTS: &[(&str, Root)] = &[
    ("b", Root::Always),
    ("bc", Root::Options),
    ("bt", Root::OnBit(12)),
    ("bf", Root::OnBit(4)),
    ("bdnz", Root::Count(16)),
    ("bdz", Root::Count(18)),
    ("bdnzt", Root::OnBit(8)),
    ("bdnzf", Root::OnBit(0)),
    ("bdzt", Root::OnBit(10)),
    ("bdzf", Root::OnBit(2)),
    ("blt", Root::Named(12, 0)),
    ("bgt", Root::Named(12, 1)),
    ("beq", Root::Named(12, 2)),
    ("bso", Root::Named(12, 3)),
    ("bun", Root::Named(12, 3)),
    ("bge", Root::Named(4, 0)),
    ("bnl", Root::Named(4, 0)),
    ("ble", Root::Named(4, 1)),
    ("bng", Root::Named(4, 1)),
    ("bne", Root::Named(4, 2)),
    ("bns", Root::Named(4, 3)),
    ("bnu", Root::Named(4, 3)),
];

/// Where a branch goes, by what follows the root of its name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Relative,
    Absolute,
    LinkRegister,
    CountRegister,
}

/// The endings of a branch's name: where it goes, and whether it links.
const ENDINGS: &[(&str, Way, u32)] = &[
    ("", Way::Relative, 0),
    ("l", Way::Relative, 1),
    ("a", Way::Absolute, 0),
    ("la", Way::Absolute, 1),
    ("lr", Way::LinkRegister, 0),
    ("lrl", Way::LinkRegister, 1),
    ("ctr", Way::CountRegister, 0),
    ("ctrl", Way::CountRegister, 1),
];

/// The options of a branch whose name ends in `+`, which says it will be taken, or `-`, which
/// says it will not: as the 64-bit processors have it, in the two bits of the options that the
/// condition or the count leaves free. `None` of a branch with no room for that.
fn predicted(options: u32, taken: bool) -> Option<u32> {
    let taken = u32::from(taken);
    Some(match options {
        // A condition alone: 0b001at and 0b011at.
        4 | 12 => options | 2 | taken,
        // The count alone: 0b1a00t and 0b1a01t.
        16 | 18 => options | 8 | taken,
        _ => return None,
    })
}

/// The word of a branch, or `None` when the name is no branch's.
fn branch(ppc: Ppc, spelled: &str, o: &[&str]) -> Option<Result<(u32, Late), Error>> {
    let (name, hint) = match spelled.strip_suffix('+') {
        Some(name) => (name, Some(true)),
        None => spelled.strip_suffix('-').map_or((spelled, None), |name| (name, Some(false))),
    };
    let (root, way, link) = ROOTS.iter().find_map(|&(root, kind)| {
        let ending = name.strip_prefix(root)?;
        let &(_, way, link) = ENDINGS.iter().find(|(text, ..)| *text == ending)?;
        Some((kind, way, link))
    })?;
    let wrong = || Error::Operands(o.join(", "));
    let bit = |operand: &str| condition_bit(operand).ok_or_else(|| bad(operand));
    // The operands a target takes: none when it is a register.
    let targets = usize::from(matches!(way, Way::Relative | Way::Absolute));
    Some((|| {
        let (options, tested, rest) = match (root, o) {
            (Root::Always | Root::Count(_), _) => (if let Root::Count(options) = root { options } else { 20 }, 0, o),
            (Root::Options, [options, tested, rest @ ..]) => (ranged(options, 0..32)? as u32, bit(tested)?, rest),
            (Root::OnBit(options), [tested, rest @ ..]) => (options, bit(tested)?, rest),
            (Root::Named(options, within), _) if o.len() == targets => (options, within, o),
            (Root::Named(options, within), [field, rest @ ..]) => {
                (options, 4 * numbered(field, &["cr"], 8).ok_or_else(|| bad(field))? + within, rest)
            }
            _ => return Err(wrong()),
        };
        if rest.len() != targets {
            return Err(wrong());
        }
        // The 32-bit processors say it by one bit whose sense turns with the branch's direction.
        let options = match hint {
            None => options,
            Some(taken) if ppc.doubleword && !matches!(root, Root::Always | Root::Options) => {
                predicted(options, taken).ok_or_else(|| Error::Mnemonic(spelled.to_owned()))?
            }
            Some(_) => return Err(Error::Mnemonic(spelled.to_owned())),
        };
        let conditional = (options << 21) | (tested << 16) | link;
        let target = |kind: RelocKind| text::expr(rest[0]).map(|expr| (kind, expr)).ok_or_else(|| bad(rest[0]));
        Ok(match (way, root) {
            // The count register cannot be counted down and be where the branch goes.
            (Way::CountRegister, Root::OnBit(_) | Root::Count(_)) if options & 4 == 0 => {
                return Err(Error::Mnemonic(name.to_owned()));
            }
            (Way::LinkRegister, _) => (x(19, 16) | conditional, None),
            (Way::CountRegister, _) => (x(19, 528) | conditional, None),
            (Way::Relative, Root::Always) => (op(18) | link, Some(target(RelocKind::PpcRel24)?)),
            (Way::Absolute, Root::Always) => (op(18) | 2 | link, Some(target(RelocKind::PpcAbs24)?)),
            (Way::Relative, _) => (op(16) | conditional, Some(target(RelocKind::PpcRel14)?)),
            (Way::Absolute, _) => (op(16) | 2 | conditional, Some(target(RelocKind::PpcAbs14)?)),
        })
    })())
}

/// The word of a line before a target or a half of an address is filled in, and that.
fn build(ppc: Ppc, name: &str, operands: &[&str]) -> Result<(u32, Late), Error> {
    if let Some(result) = branch(ppc, name, operands) {
        return result;
    }
    // The name as it is, then without a `.`, then without an `o` before that.
    let stem = name.strip_suffix('.');
    let mut spellings = vec![(name, false, false)];
    spellings.extend(stem.map(|stem| (stem, true, false)));
    spellings.extend(stem.unwrap_or(name).strip_suffix('o').map(|plain| (plain, stem.is_some(), true)));
    let mut named = false;
    for (base, dot, overflow) in spellings {
        let fits = |row: &Row| ppc.has(row.set) && (!dot || row.dot != 0) && (!overflow || row.overflow);
        if let Some(row) = ROWS.get(base).filter(|row| fits(row)) {
            named = true;
            if row.args.len() == operands.len() {
                return row.encode(dot, overflow, operands);
            }
        }
        if let Some((real, rewritten)) = rewrite(ppc, base, operands)? {
            let row = &ROWS[real];
            let rewritten: Vec<&str> = rewritten.iter().map(String::as_str).collect();
            if fits(row) && row.args.len() == rewritten.len() {
                return row.encode(dot, overflow, &rewritten);
            }
        }
    }
    Err(if named { Error::Operands(operands.join(", ")) } else { Error::Mnemonic(name.to_owned()) })
}

/// The word of one line at `address`, and the symbol it names when it names one.
pub(crate) fn encode(ppc: Ppc, line: &str, address: u64) -> Result<(u32, Option<Fixup>), Error> {
    let (name, rest) = text::mnemonic(line);
    match build(ppc, name, &text::operands(rest))? {
        (word, Some((kind, expr))) => kind.place(word, address, expr),
        (word, None) => Ok((word, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Ppc = Ppc { doubleword: true, paired: true, vector: true };

    fn word(line: &str, address: u64) -> Result<u32, Error> {
        encode(ALL, line, address).map(|(word, _)| word)
    }

    #[test]
    fn a_function_s_frame() {
        assert_eq!(word("stwu 1, -16(1)", 0), Ok(0x9421_fff0));
        assert_eq!(word("mflr 0", 0), Ok(0x7c08_02a6));
        assert_eq!(word("stw 0, 20(1)", 0), Ok(0x9001_0014));
        assert_eq!(word("mr 31, 3", 0), Ok(0x7c7f_1b78));
        assert_eq!(word("li 3, 1", 0), Ok(0x3860_0001));
        assert_eq!(word("lis 4, -32768", 0), Ok(0x3c80_8000));
        assert_eq!(word("lis 4, 0x8000", 0), Ok(0x3c80_8000));
        assert_eq!(word("lwz 0, 20(1)", 0), Ok(0x8001_0014));
        assert_eq!(word("mtlr 0", 0), Ok(0x7c08_03a6));
        assert_eq!(word("addi 1, 1, 16", 0), Ok(0x3821_0010));
        assert_eq!(word("blr", 0), Ok(0x4e80_0020));
        assert_eq!(word("mtctr 12", 0), Ok(0x7d89_03a6));
        assert_eq!(word("bctrl", 0), Ok(0x4e80_0421));
        assert_eq!(word("nop", 0), Ok(0x6000_0000));
        assert_eq!(word("sc", 0), Ok(0x4400_0002));
    }

    #[test]
    fn a_register_by_its_letter() {
        assert_eq!(word("addi r3, sp, 8", 0), word("addi 3, 1, 8", 0));
        assert_eq!(word("lwz %r3, 4(%r4)", 0), word("lwz 3, 4(4)", 0));
        assert_eq!(word("fadd f1, f2, f3", 0), Ok(0xfc22_182a));
        assert_eq!(word("cmplwi cr7, r4, 5", 0), Ok(0x2b84_0005));
        assert_eq!(word("lwz 3, (4)", 0), word("lwz 3, 0(4)", 0));
        assert!(matches!(word("addi r32, 1, 8", 0), Err(Error::Operands(_))));
    }

    #[test]
    fn branches_by_name() {
        assert_eq!(word("bl 0x200", 0x100), Ok(0x4800_0101));
        assert_eq!(word("b 0x100", 0x100), Ok(0x4800_0000));
        assert_eq!(word("ba 0x100", 0x8000_0000), Ok(0x4800_0102));
        assert_eq!(word("bne 0xf8", 0x100), Ok(0x4082_fff8));
        assert_eq!(word("beq cr7, 0x110", 0x100), Ok(0x419e_0010));
        assert_eq!(word("bt 4*cr7+eq, 0x110", 0x100), Ok(0x419e_0010));
        assert_eq!(word("bdnz 0x100", 0x100), Ok(0x4200_0000));
        assert_eq!(word("beqlr", 0), Ok(0x4d82_0020));
        assert_eq!(word("bnelr cr1", 0), Ok(0x4c86_0020));
        assert_eq!(word("bgectr", 0), Ok(0x4c80_0420));
        assert_eq!(word("bclr 20, 0", 0), word("blr", 0));
        assert_eq!(word("bc 12, 2, 0x110", 0x100), word("beq 0x110", 0x100));
        assert!(matches!(word("bne 0x20000", 0), Err(Error::Range(_))));
        assert!(matches!(word("bne 0x102", 0x100), Err(Error::Range(_))));
        assert!(matches!(word("b 0x2000000", 0), Err(Error::Range(_))));
        assert!(matches!(word("bdnzctr", 0), Err(Error::Mnemonic(_))));
        assert!(matches!(word("beq", 0), Err(Error::Operands(_))));
    }

    #[test]
    fn the_simplified_names() {
        assert_eq!(word("slwi 3, 3, 2", 0), Ok(0x5463_103a));
        assert_eq!(word("srwi 3, 3, 8", 0), Ok(0x5463_c23e));
        assert_eq!(word("srwi 3, 3, 8", 0), word("rlwinm 3, 3, 24, 8, 31", 0));
        assert_eq!(word("clrlwi. 3, 4, 16", 0), word("rlwinm. 3, 4, 0, 16, 31", 0));
        assert_eq!(word("extrwi 3, 4, 8, 16", 0), word("rlwinm 3, 4, 24, 24, 31", 0));
        assert_eq!(word("insrwi 3, 4, 8, 16", 0), word("rlwimi 3, 4, 8, 16, 23", 0));
        assert_eq!(word("sldi 3, 4, 3", 0), word("rldicr 3, 4, 3, 60", 0));
        assert_eq!(word("srdi 3, 4, 3", 0), word("rldicl 3, 4, 61, 3", 0));
        assert_eq!(word("sub 3, 4, 5", 0), word("subf 3, 5, 4", 0));
        assert_eq!(word("subi 3, 4, 8", 0), word("addi 3, 4, -8", 0));
        assert_eq!(word("la 3, 8(4)", 0), word("addi 3, 4, 8", 0));
        assert_eq!(word("cmpwi 3, 0", 0), Ok(0x2c03_0000));
        assert_eq!(word("cmpdi 3, 0", 0), Ok(0x2c23_0000));
        assert_eq!(word("crclr 6", 0), Ok(0x4cc6_3182));
        assert_eq!(word("crset 4*cr1+eq", 0), Ok(0x4cc6_3242));
        assert_eq!(word("mtcr 3", 0), word("mtcrf 255, 3", 0));
        assert_eq!(word("mfsrr0 3", 0), word("mfspr 3, 26", 0));
        assert_eq!(word("trap", 0), Ok(0x7fe0_0008));
        assert_eq!(word("twlti 3, 0", 0), word("twi 16, 3, 0", 0));
        assert_eq!(word("twne 3, 4", 0), word("tw 24, 3, 4", 0));
        assert!(matches!(word("slwi 3, 3, 32", 0), Err(Error::Range(_))));
        assert!(matches!(word("mr 3", 0), Err(Error::Operands(_))));
    }

    #[test]
    fn the_endings_of_a_name() {
        assert_eq!(word("add. 3, 4, 5", 0), Ok(0x7c64_2a15));
        assert_eq!(word("addo 3, 4, 5", 0), Ok(0x7c64_2e14));
        assert_eq!(word("addo. 3, 4, 5", 0), Ok(0x7c64_2e15));
        assert_eq!(word("andi. 3, 4, 0xff", 0), Ok(0x7083_00ff));
        assert_eq!(word("stwcx. 3, 0, 4", 0), Ok(0x7c60_212d));
        assert_eq!(word("li. 3, 1", 0), Err(Error::Mnemonic("li.".to_owned())));
        assert_eq!(word("mulhwo 3, 4, 5", 0), Err(Error::Mnemonic("mulhwo".to_owned())));
        assert_eq!(word("lwzx. 3, 4, 5", 0), Err(Error::Mnemonic("lwzx.".to_owned())));
        assert_eq!(word("frobnicate 1", 0), Err(Error::Mnemonic("frobnicate".to_owned())));
        assert!(matches!(word("add 3, 4", 0), Err(Error::Operands(_))));
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        assert!(matches!(word("li 3, 0x8000", 0), Err(Error::Range(_))));
        assert!(matches!(word("ori 3, 3, -1", 0), Err(Error::Range(_))));
        assert!(matches!(word("lwz 3, 0x8000(4)", 0), Err(Error::Range(_))));
        assert!(matches!(word("ld 3, 6(4)", 0), Err(Error::Range(_))));
        assert!(matches!(word("psq_l 1, 0x800(3), 0, 0", 0), Err(Error::Range(_))));
        assert!(matches!(word("vspltisw 0, 16", 0), Err(Error::Range(_))));
    }

    #[test]
    fn the_system_and_the_doubleword() {
        assert_eq!(word("sync", 0), Ok(0x7c00_04ac));
        assert_eq!(word("isync", 0), Ok(0x4c00_012c));
        assert_eq!(["lwsync", "ptesync"].map(|name| word(name, 0)), [Ok(0x7c20_04ac), Ok(0x7c40_04ac)]);
        assert_eq!(word("eieio", 0), Ok(0x7c00_06ac));
        assert_eq!(word("rfi", 0), Ok(0x4c00_0064));
        assert_eq!(word("mfmsr 3", 0), Ok(0x7c60_00a6));
        assert_eq!(word("mtmsr 3", 0), Ok(0x7c60_0124));
        assert_eq!(word("mfcr 12", 0), Ok(0x7d80_0026));
        assert_eq!(word("dcbz 0, 3", 0), Ok(0x7c00_1fec));
        assert_eq!(word("std 0, 16(1)", 0), Ok(0xf801_0010));
        assert_eq!(word("stdu 1, -112(1)", 0), Ok(0xf821_ff91));
        assert_eq!(word("ld 2, 40(1)", 0), Ok(0xe841_0028));
        assert_eq!(word("fmr 1, 2", 0), Ok(0xfc20_1090));
        assert_eq!(word("lfd 1, 8(3)", 0), Ok(0xc823_0008));
        assert_eq!(word("fmuls 1, 2, 3", 0), Ok(0xec22_00f2));
    }

    #[test]
    fn the_paired_singles() {
        assert_eq!(word("psq_l 1, 0(3), 0, 0", 0), Ok(0xe023_0000));
        assert_eq!(word("psq_st 1, -8(3), 1, 7", 0), Ok(0xf023_fff8));
        assert_eq!(word("psq_lx 1, 3, 4, 0, 0", 0), Ok(0x1023_200c));
        assert_eq!(word("ps_add 1, 2, 3", 0), Ok(0x1022_182a));
        assert_eq!(word("ps_madd 1, 2, 3, 4", 0), Ok(0x1022_20fa));
        assert_eq!(word("ps_merge00 1, 2, 3", 0), Ok(0x1022_1c20));
        assert_eq!(word("ps_mr f1, f2", 0), Ok(0x1020_1090));
        let plain = Ppc::default();
        assert_eq!(encode(plain, "ps_add 1, 2, 3", 0), Err(Error::Mnemonic("ps_add".to_owned())));
        assert_eq!(encode(plain, "vxor 0, 0, 0", 0), Err(Error::Mnemonic("vxor".to_owned())));
        assert_eq!(encode(plain, "ld 2, 40(1)", 0), Err(Error::Mnemonic("ld".to_owned())));
        assert_eq!(encode(plain, "cmpdi 3, 0", 0), Err(Error::Mnemonic("cmpdi".to_owned())));
    }

    #[test]
    fn the_vector_unit() {
        assert_eq!(word("vaddubm 1, 2, 3", 0), Ok(0x1022_1800));
        assert_eq!(word("vxor v0, v0, v0", 0), Ok(0x1000_04c4));
        assert_eq!(word("lvx 0, 0, 3", 0), Ok(0x7c00_18ce));
        assert_eq!(word("stvx 0, 0, 3", 0), Ok(0x7c00_19ce));
        assert_eq!(word("vspltisw 0, -1", 0), Ok(0x101f_038c));
        assert_eq!(word("vperm 1, 2, 3, 4", 0), Ok(0x1022_192b));
        assert_eq!(word("vsldoi 1, 2, 3, 4", 0), Ok(0x1022_192c));
        assert_eq!(word("vcmpequb. 1, 2, 3", 0), Ok(0x1022_1c06));
        assert_eq!(word("vmaddfp 1, 2, 3, 4", 0), Ok(0x1022_20ee));
        assert_eq!(word("vmr 1, 2", 0), word("vor 1, 2, 2", 0));
        assert_eq!(word("mfvrsave 3", 0), word("mfspr 3, 256", 0));
    }

    #[test]
    fn a_symbol_is_left_for_later() {
        let fixup = |line: &str| encode(ALL, line, 0).map(|(word, fixup)| (word, fixup.map(|f| (f.kind, f.symbol, f.addend))));
        assert_eq!(fixup("bl main"), Ok((0x4800_0001, Some((RelocKind::PpcRel24, "main".to_owned(), 0)))));
        assert_eq!(fixup("bne cr1, loop"), Ok((0x4086_0000, Some((RelocKind::PpcRel14, "loop".to_owned(), 0)))));
        assert_eq!(fixup("lis 3, table@ha"), Ok((0x3c60_0000, Some((RelocKind::PpcHa16, "table".to_owned(), 0)))));
        assert_eq!(fixup("ori 3, 3, table@l"), Ok((0x6063_0000, Some((RelocKind::PpcLo16, "table".to_owned(), 0)))));
        assert_eq!(fixup("lwz 4, table+4@l(3)"), Ok((0x8083_0000, Some((RelocKind::PpcLo16, "table".to_owned(), 4)))));
        assert_eq!(fixup("lwz 4, (table+4)@l(3)"), fixup("lwz 4, table+4@l(3)"));
        assert_eq!(fixup("ld 4, table@l(3)"), Ok((0xe883_0000, Some((RelocKind::PpcLo16Ds, "table".to_owned(), 0)))));
        assert_eq!(fixup("lis 3, table@h"), Ok((0x3c60_0000, Some((RelocKind::PpcHi16, "table".to_owned(), 0)))));
        assert_eq!(fixup("bla start"), Ok((0x4800_0003, Some((RelocKind::PpcAbs24, "start".to_owned(), 0)))));
        assert_eq!(fixup("addi 3, 3, table"), Err(Error::Symbol("table".to_owned())));
        assert!(matches!(fixup("ld 4, table@ha(3)"), Err(Error::Operands(_))));
    }

    #[test]
    fn what_a_64_bit_program_is_made_of() {
        assert_eq!(word("ld 3, 8(4)", 0), Ok(0xe864_0008));
        assert_eq!(word("ldu 3, 8(4)", 0), Ok(0xe864_0009));
        assert_eq!(word("std 3, 8(4)", 0), Ok(0xf864_0008));
        assert_eq!(word("ldx 3, 4, 5", 0), Ok(0x7c64_282a));
        assert_eq!(word("stdx 3, 4, 5", 0), Ok(0x7c64_292a));
        assert_eq!(word("clrldi 3, 4, 32", 0), Ok(0x7883_0020));
        assert_eq!(word("sldi 3, 4, 3", 0), Ok(0x7883_1f24));
        assert_eq!(word("srdi 3, 4, 3", 0), Ok(0x7883_e8c2));
        assert_eq!(word("rldic 3, 4, 2, 30", 0), Ok(0x7883_1788));
        assert_eq!(word("rldimi 3, 4, 2, 30", 0), Ok(0x7883_178c));
        assert_eq!(word("sld 3, 4, 5", 0), Ok(0x7c83_2836));
        assert_eq!(word("srd 3, 4, 5", 0), Ok(0x7c83_2c36));
        assert_eq!(word("srad 3, 4, 5", 0), Ok(0x7c83_2e34));
        assert_eq!(word("sradi 3, 4, 3", 0), Ok(0x7c83_1e74));
        assert_eq!(word("mulld 3, 4, 5", 0), Ok(0x7c64_29d2));
        assert_eq!(word("divd 3, 4, 5", 0), Ok(0x7c64_2bd2));
        assert_eq!(word("divdu 3, 4, 5", 0), Ok(0x7c64_2b92));
        assert_eq!(word("extsw 3, 4", 0), Ok(0x7c83_07b4));
        assert_eq!(word("cmpd 3, 4", 0), Ok(0x7c23_2000));
        assert_eq!(word("cmpld 3, 4", 0), Ok(0x7c23_2040));
        assert_eq!(word("cmpldi 3, 5", 0), Ok(0x2823_0005));
    }

    #[test]
    fn a_place_in_the_table_of_contents() {
        let fixup = |line: &str| encode(ALL, line, 0).map(|(word, fixup)| (word, fixup.map(|f| (f.kind, f.symbol, f.addend))));
        assert_eq!(fixup("ld 4, text@toc(2)"), Ok((0xe882_0000, Some((RelocKind::PpcToc16Ds, "text".to_owned(), 0)))));
        assert_eq!(fixup("addi 4, 2, text+8@toc"), Ok((0x3882_0000, Some((RelocKind::PpcToc16, "text".to_owned(), 8)))));
        assert_eq!(fixup("addis 4, 2, text@toc@ha"), Ok((0x3c82_0000, Some((RelocKind::PpcTocHa16, "text".to_owned(), 0)))));
        assert_eq!(fixup("addi 4, 4, text@toc@l"), Ok((0x3884_0000, Some((RelocKind::PpcTocLo16, "text".to_owned(), 0)))));
        assert_eq!(fixup("ld 4, text@toc@l(4)"), Ok((0xe884_0000, Some((RelocKind::PpcTocLo16Ds, "text".to_owned(), 0)))));
        assert!(matches!(fixup("ld 4, text@toc@ha(4)"), Err(Error::Operands(_))));
        // A number has no place there: only a linker knows where the table is.
        assert!(matches!(fixup("addi 4, 2, 8@toc"), Err(Error::Symbol(_))));
    }

    #[test]
    fn a_place_in_a_thread_s_own_data() {
        let fixup = |line: &str| encode(ALL, line, 0).map(|(word, fixup)| (word, fixup.map(|f| (f.kind, f.symbol, f.addend))));
        assert_eq!(fixup("addis 3, 13, own@tprel@ha"), Ok((0x3c6d_0000, Some((RelocKind::PpcThreadHa16, "own".to_owned(), 0)))));
        assert_eq!(fixup("lwz 3, own+4@tprel@l(3)"), Ok((0x8063_0000, Some((RelocKind::PpcThreadLo16, "own".to_owned(), 4)))));
        assert_eq!(fixup("ld 3, own@tprel@l(3)"), Ok((0xe863_0000, Some((RelocKind::PpcThreadLo16Ds, "own".to_owned(), 0)))));
        assert_eq!(fixup("lwz 3, own@tprel(13)"), Ok((0x806d_0000, Some((RelocKind::PpcThread16, "own".to_owned(), 0)))));
        assert_eq!(fixup("ld 3, own@tprel(13)"), Ok((0xe86d_0000, Some((RelocKind::PpcThread16Ds, "own".to_owned(), 0)))));
        assert!(matches!(fixup("lwz 3, own@got@l(3)"), Err(Error::Operands(_))));
    }

    #[test]
    fn a_branch_with_a_hint() {
        assert_eq!(word("beq+ cr7, 0x110", 0x100), Ok(0x41fe_0010));
        assert_eq!(word("beq- cr7, 0x110", 0x100), Ok(0x41de_0010));
        assert_eq!(word("bne+ 0xf8", 0x100), Ok(0x40e2_fff8));
        assert_eq!(word("bne- 0xf8", 0x100), Ok(0x40c2_fff8));
        assert_eq!(word("bdnz+ 0x100", 0x100), Ok(0x4320_0000));
        assert_eq!(word("bdz- 0x100", 0x100), Ok(0x4340_0000));
        assert_eq!(word("bnelr-", 0), Ok(0x4cc2_0020));
        assert_eq!(word("beqctrl+", 0), Ok(0x4de2_0421));
        assert_eq!(word("b+ 0x100", 0x100), Err(Error::Mnemonic("b+".to_owned())));
        assert_eq!(word("bdnzt+ eq, 0x100", 0x100), Err(Error::Mnemonic("bdnzt+".to_owned())));
        // The older processors say it in another way.
        assert_eq!(encode(Ppc::default(), "beq+ 0x110", 0x100), Err(Error::Mnemonic("beq+".to_owned())));
    }

    #[test]
    fn a_half_of_a_distance_from_the_table_of_contents() {
        let fixup = |line: &str| encode(ALL, line, 0).map(|(word, fixup)| (word, fixup.map(|f| (f.kind, f.symbol, f.addend))));
        assert_eq!(fixup("addis 3, 2, entry@toc@ha"), Ok((0x3c62_0000, Some((RelocKind::PpcTocHa16, "entry".to_owned(), 0)))));
        assert_eq!(fixup("ld 3, entry@toc@l(3)"), Ok((0xe863_0000, Some((RelocKind::PpcTocLo16Ds, "entry".to_owned(), 0)))));
        assert_eq!(fixup("addi 3, 3, entry+8@toc@l"), Ok((0x3863_0000, Some((RelocKind::PpcTocLo16, "entry".to_owned(), 8)))));
        assert!(matches!(fixup("lis 3, entry@toc@h"), Err(Error::Operands(_))));
    }

    #[test]
    fn the_doubleword_machine() {
        assert_eq!(word("cmpd 3, 4", 0), Ok(0x7c23_2000));
        assert_eq!(word("cmpld 3, 4", 0), Ok(0x7c23_2040));
        assert_eq!(word("cmpldi 3, 9", 0), Ok(0x2823_0009));
        assert_eq!(word("mulld 3, 4, 5", 0), Ok(0x7c64_29d2));
        assert_eq!(word("mulhd 3, 4, 5", 0), Ok(0x7c64_2892));
        assert_eq!(word("mulhdu 3, 4, 5", 0), Ok(0x7c64_2812));
        assert_eq!(word("divd 3, 4, 5", 0), Ok(0x7c64_2bd2));
        assert_eq!(word("divdu 3, 4, 5", 0), Ok(0x7c64_2b92));
        assert_eq!(word("sld 3, 4, 5", 0), Ok(0x7c83_2836));
        assert_eq!(word("srd 3, 4, 5", 0), Ok(0x7c83_2c36));
        assert_eq!(word("srad 3, 4, 5", 0), Ok(0x7c83_2e34));
        assert_eq!(word("sradi 3, 4, 33", 0), Ok(0x7c83_0e76));
        assert_eq!(word("clrldi 3, 4, 32", 0), Ok(0x7883_0020));
        assert_eq!(word("extsw 3, 4", 0), Ok(0x7c83_07b4));
        assert_eq!(word("cntlzd 3, 4", 0), Ok(0x7c83_0074));
        assert_eq!(word("ldx 3, 4, 5", 0), Ok(0x7c64_282a));
        assert_eq!(word("stdx 3, 4, 5", 0), Ok(0x7c64_292a));
        assert_eq!(word("stdux 1, 1, 0", 0), Ok(0x7c21_016a));
        assert_eq!(word("ldbrx 3, 4, 5", 0), Ok(0x7c64_2c28));
        assert_eq!(word("stdbrx 3, 4, 5", 0), Ok(0x7c64_2d28));
        assert_eq!(word("fcfid 1, 2", 0), Ok(0xfc20_169c));
        assert_eq!(word("fctidz 1, 2", 0), Ok(0xfc20_165e));
        assert_eq!(word("fmadd 1, 2, 3, 4", 0), Ok(0xfc22_20fa));
        assert_eq!(encode(Ppc::default(), "ldbrx 3, 4, 5", 0), Err(Error::Mnemonic("ldbrx".to_owned())));
    }

    #[test]
    fn a_half_of_a_number() {
        assert_eq!(word("lis 3, 0x80018000@ha", 0), Ok(0x3c60_8002));
        assert_eq!(word("lis 3, 0x80018000@h", 0), Ok(0x3c60_8001));
        assert_eq!(word("addi 3, 3, 0x80018000@l", 0), Ok(0x3863_8000));
    }
}
