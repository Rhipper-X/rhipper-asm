//! Instruction selection: each operation of the legalized form as PowerPC instructions over
//! virtual registers.
//!
//! `r0` and `f0` are kept out of the allocator's hands: each holds a number, an offset or a
//! value on its way between the two units for the length of one group of instructions. Where
//! an instruction makes an address `r0` reads as zero, so it is only ever an index. The
//! condition register's first field holds a comparison from the instruction that makes it to
//! the branch that reads it, which are never apart.
//!
//! The integer and the floating-point registers have no instruction between them on this
//! processor: a value crosses through a doubleword of the frame.

use super::{ARG_REGS, CALLEE_SAVED, CALLER_SAVED, DOUBLE, FPR, INT, Kind, MI, Place, PowerPc64, SINGLE, StackOp, Test, Where};
use std::collections::{HashMap, HashSet};

use crate::Error;
use crate::lir::{AbiVal, AsmOperand, AsmPlace, B, Callee, Class, Cond, Conv, FOp, Func, Inst, Mem, Op, Rhs, Term, V};
use crate::regalloc::{Reg, Role};

use Role::{Def, Tmp, Use, UseDef};

/// What the frame must have beside the slots, as selection found it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Frame {
    /// The most doublewords the arguments of one call take.
    pub(super) outgoing: u32,
    /// Whether the function calls, and so must save the link register.
    pub(super) calls: bool,
    /// Whether an instruction passes a value through the frame's doubleword.
    pub(super) scratch: bool,
    /// The units an inline assembly destroys that the function must give back as it got them.
    pub(super) saved: u64,
}

pub(super) struct Selected {
    /// The instructions of each block, in the order of the layout.
    pub(super) blocks: Vec<Vec<MI>>,
    pub(super) succs: Vec<Vec<usize>>,
    pub(super) classes: Vec<u8>,
    pub(super) frame: Frame,
}

struct Sel<'a> {
    target: PowerPc64,
    name: &'a str,
    out: Vec<MI>,
    classes: Vec<u8>,
    frame: Frame,
    /// The inline assemblies so far: each one's labels are its own.
    assemblies: u32,
    /// The labels within blocks so far.
    locals: u32,
    /// The registers that are only ever the address of a place in a slot, and that place: a load
    /// or a store names the place itself.
    places: HashMap<V, (u32, i32)>,
    /// Those of them that something else reads, which are made.
    made: HashSet<V>,
    /// The registers that only ever hold a number, and it.
    numbers: HashMap<V, u64>,
    /// The registers that only ever hold the low 32 bits of another that is written once, and
    /// that other, with whether the bits over them are the sign's.
    widened: HashMap<V, (V, bool)>,
    /// The registers that only ever hold the sum of two others that are written once.
    sums: HashMap<V, (V, V)>,
    /// The registers that only ever hold one or zero by a comparison of others that are written
    /// once, or by other such registers.
    flags: HashMap<V, Flag>,
    /// Those of them that only branches, choices and other flags read, which compare for
    /// themselves: they are not made.
    unmade: HashSet<V>,
    /// The integer registers that only ever hold the bits of a floating-point one that is
    /// written once, and that one.
    bits: HashMap<V, V>,
    /// The floating-point registers that only ever hold another that is written once without
    /// its sign.
    absolutes: HashMap<V, V>,
    /// The registers that only ever hold another that is written once without the highest of
    /// its low 32 bits, or of all 64: that other, and whether it is of all 64.
    cleared: HashMap<V, (V, bool)>,
    /// What is known of the whole of a register that is written once: that it is below two to
    /// the 32nd, and that it is a 32-bit number with its sign carried up.
    clean: HashMap<V, (bool, bool)>,
    /// The registers that only ever hold another that is written once shifted left, and by how
    /// many bits.
    shifted: HashMap<V, (V, u32)>,
    /// The same of a shift right that brings in zeros.
    unshifted: HashMap<V, (V, u32)>,
    /// The registers that only ever hold the bits of another that is written once that a mask
    /// has, and the mask.
    masks: HashMap<V, (V, u64)>,
    /// The registers that only ever hold another that is written once with a number added.
    offsets: HashMap<V, (V, u64)>,
    /// How many instructions read each register.
    reads: HashMap<V, u32>,
    /// The numbers a copy in the block that makes them reads.
    near: HashSet<V>,
    /// The registers a halfword or a word is loaded into that are only read to carry its sign
    /// up into a register that is written once, and that register: the load writes it.
    signs: HashMap<V, V>,
    /// The registers such a load writes.
    loaded: HashSet<V>,
}

/// What a register that holds one or zero says.
#[derive(Debug, Clone, Copy)]
enum Flag {
    /// How two registers compare.
    Ints(Cond, V, Rhs),
    /// That the first is greater than the second, or else equal to it, and neither is a NaN.
    Floats {
        gt: bool,
        a: V,
        b: V,
    },
    /// That neither of two floating-point registers is a NaN.
    Ordered(V, V),
    /// The opposite of another, either of two others, both of them, and another as it is.
    Not(V),
    Either(V, V),
    Both(V, V),
    Same(V),
}

/// How deep a flag is followed through the flags it is made of.
const DEPTH: u32 = 12;

/// Where a branch goes: a block, by its place in the layout, or a label within a block.
#[derive(Debug, Clone)]
enum To {
    Block(usize),
    Local(String),
}

/// The bits of a single as an integer, and of a double: what the frame's doubleword is written
/// and read for.
const BITS_SINGLE: &str = "stfs\t{1},{T}(1)\nlwz\t{0},{T}(1)";
const BITS_DOUBLE: &str = "stfd\t{1},{T}(1)\nld\t{0},{T}(1)";

/// The one instruction that leaves of a register the bits a mask has, if there is one.
pub(super) fn masked(mask: u64) -> Option<String> {
    let run = |mask: u64| mask != 0 && (mask >> mask.trailing_zeros()).wrapping_add(1).is_power_of_two();
    if mask == 0 || mask == u64::MAX {
        None
    } else if mask & 1 != 0 && run(mask) {
        Some(format!("clrldi\t{{0}},{{1}},{}", mask.leading_zeros()))
    } else if run(!mask) && !mask & 1 != 0 {
        Some(format!("rldicr\t{{0}},{{1}},0,{}", 63 - mask.trailing_zeros()))
    } else if u32::try_from(mask).is_ok() && run(mask) {
        Some(format!("rlwinm\t{{0}},{{1}},0,{},{}", mask.leading_zeros() - 32, 31 - mask.trailing_zeros()))
    } else {
        None
    }
}

fn v(v: V) -> Reg {
    Reg::V(v)
}

fn plain(text: impl Into<String>, regs: &[(Reg, Role)]) -> MI {
    MI { kind: Kind::Plain, text: text.into(), regs: regs.to_vec(), clobbers: 0, toc: None }
}

fn fits16(value: i64) -> bool {
    (-0x8000..0x8000).contains(&value)
}

fn copy(class: u8, from: Reg, to: Reg) -> MI {
    let text = if class == INT { "mr\t{1},{0}" } else { "fmr\t{1},{0}" };
    MI { kind: Kind::Copy(class), text: text.to_owned(), regs: vec![(from, Use), (to, Def)], clobbers: 0, toc: None }
}

/// The lines that put a number in a general register, which is written as the text names it:
/// `0`, or a field.
pub(super) fn number(reg: &str, value: u64) -> Vec<String> {
    let mut lines = Vec::new();
    // The low 32 bits with their sign carried up.
    let word = |lines: &mut Vec<String>, value: i32| {
        if fits16(i64::from(value)) {
            lines.push(format!("li\t{reg},{value}"));
        } else {
            lines.push(format!("lis\t{reg},{}", (value >> 16) as i16));
            if value & 0xffff != 0 {
                lines.push(format!("ori\t{reg},{reg},{}", value & 0xffff));
            }
        }
    };
    if value as i64 == i64::from(value as i32) {
        word(&mut lines, value as i32);
    } else if value <= u64::from(u32::MAX) {
        word(&mut lines, value as i32);
        lines.push(format!("clrldi\t{reg},{reg},32"));
    } else {
        word(&mut lines, (value >> 32) as i32);
        lines.push(format!("sldi\t{reg},{reg},32"));
        if value >> 16 & 0xffff != 0 {
            lines.push(format!("oris\t{reg},{reg},{}", value >> 16 & 0xffff));
        }
        if value & 0xffff != 0 {
            lines.push(format!("ori\t{reg},{reg},{}", value & 0xffff));
        }
    }
    lines
}

/// The register an inline assembly's constraint names, as the allocator numbers it.
fn named(name: &str) -> Option<u8> {
    let digits = |prefix: &str| name.strip_prefix(prefix).and_then(|digits| digits.parse::<u8>().ok()).filter(|&n| n < 32);
    digits("r").or_else(|| digits("f").map(|n| FPR + n))
}

impl Sel<'_> {
    fn class(&self, v: V) -> u8 {
        self.classes[v as usize]
    }

    fn push(&mut self, mi: MI) {
        self.out.push(mi);
    }

    fn copy(&mut self, from: V, to: V) {
        self.push(copy(self.class(to), v(from), v(to)));
    }

    /// An instruction that passes a value through the frame's doubleword, `{T}` in its text.
    fn through(&mut self, text: impl Into<String>, regs: &[(Reg, Role)]) {
        self.frame.scratch = true;
        self.push(plain(text, regs));
    }

    /// `rest` after the number is put in `r0`.
    fn through_r0(&mut self, value: i64, rest: &str, regs: &[(Reg, Role)]) {
        let mut lines = number("0", value as u64);
        lines.push(rest.to_owned());
        self.push(plain(lines.join("\n"), regs));
    }

    /// A shift right of what was shifted left by as much, which is the low bits widened: one
    /// instruction from the register that was shifted, or two where a number whose low bits are
    /// all zero was added in between, which is that number shifted back added first.
    fn shifted_back(&mut self, signed: bool, d: V, a: V, count: u64) -> bool {
        let (from, added) = self.offsets.get(&a).map_or((a, 0), |&(from, added)| (from, added as i64));
        let Some(&(x, by)) = self.shifted.get(&from) else { return false };
        let add = added >> by;
        if u64::from(by) != count || add << by != added || !fits16(add) {
            return false;
        }
        let widen = |from: &str| match (signed, count) {
            (true, 32) => Some(format!("extsw\t{{0}},{from}")),
            (true, 48) => Some(format!("extsh\t{{0}},{from}")),
            (true, 56) => Some(format!("extsb\t{{0}},{from}")),
            (true, _) => None,
            (false, _) => Some(format!("clrldi\t{{0}},{from},{count}")),
        };
        let text = if add == 0 { widen("{1}") } else { widen("{0}").map(|widen| format!("addi\t{{0}},{{1}},{add}\n{widen}")) };
        let Some(text) = text else { return false };
        self.push(plain(text, &[(v(d), Def), (v(x), Use)]));
        true
    }

    /// A shift by a number and a mask, one after the other, as the one instruction that turns
    /// a register round and keeps a run of its bits, with the register it reads: a mask of
    /// what was shifted, or a shift of what was masked to its low bits.
    fn rotated(&self, op: Op, a: V, number: u64) -> Option<(String, V)> {
        let run = |mask: u64| mask != 0 && (mask >> mask.trailing_zeros()).wrapping_add(1).is_power_of_two();
        let low = |mask: u64| mask & 1 != 0 && mask.wrapping_add(1).is_power_of_two();
        // The run of a word's bits as the instruction of words numbers them, from the highest.
        let word =
            |turn: u32, mask: u64| format!("rlwinm\t{{0}},{{1}},{turn},{},{}", mask.leading_zeros() - 32, 31 - mask.trailing_zeros());
        match op {
            Op::And => {
                if let Some(&(from, by)) = self.shifted.get(&a).filter(|&&(_, by)| by > 0) {
                    // The bits the shift left zero are zero whatever the mask says.
                    let mask = number & u64::MAX << by;
                    if run(mask) && mask.trailing_zeros() == by {
                        return Some((format!("rldic\t{{0}},{{1}},{by},{}", mask.leading_zeros()), from));
                    }
                    if run(mask) && by < 32 && mask <= 0xffff_ffff {
                        return Some((word(by, mask), from));
                    }
                }
                let &(from, by) = self.unshifted.get(&a).filter(|&&(_, by)| by > 0)?;
                let mask = number & u64::MAX >> by;
                if low(mask) {
                    Some((format!("rldicl\t{{0}},{{1}},{},{}", 64 - by, mask.leading_zeros()), from))
                } else if run(mask) && 63 - mask.leading_zeros() + by < 32 {
                    // Every bit kept comes from the low word.
                    Some((word(32 - by, mask), from))
                } else {
                    None
                }
            }
            Op::Lshr | Op::Shl if (1..64).contains(&number) => {
                let by = number as u32;
                let &(from, mask) = self.masks.get(&a).filter(|&&(_, mask)| low(mask))?;
                if op == Op::Lshr {
                    let kept = mask >> by;
                    (kept != 0).then(|| (format!("rldicl\t{{0}},{{1}},{},{}", 64 - by, kept.leading_zeros()), from))
                } else {
                    let kept = mask << by;
                    (kept >> by == mask).then(|| (format!("rldic\t{{0}},{{1}},{by},{}", kept.leading_zeros()), from))
                }
            }
            _ => None,
        }
    }

    fn bin(&mut self, op: Op, d: V, a: V, b: Rhs) {
        // A number in a register is as good as one in the instruction, if there is room there.
        let (a, b) = match b {
            Rhs::V(b) if !matches!(op, Op::Sub | Op::Shl | Op::Lshr | Op::Ashr) && !self.numbers.contains_key(&b) => {
                if self.numbers.contains_key(&a) { (b, Rhs::V(a)) } else { (a, Rhs::V(b)) }
            }
            b => (a, b),
        };
        let number = match b {
            Rhs::V(b) => self.numbers.get(&b).copied(),
            Rhs::Imm(b) => Some(i64::from(b as i32) as u64),
        };
        if op == Op::And && number == Some(0xffff_ffff) && self.clean.get(&a).is_some_and(|&(zero, _)| zero) {
            self.copy(a, d);
            return;
        }
        if matches!(op, Op::Lshr | Op::Ashr)
            && let Some(count) = number
            && self.shifted_back(op == Op::Ashr, d, a, count)
        {
            return;
        }
        if let Some((text, from)) = number.and_then(|number| self.rotated(op, a, number)) {
            self.push(plain(text, &[(v(d), Def), (v(from), Use)]));
            return;
        }
        if op == Op::And
            && let Some(text) = number.and_then(masked)
        {
            self.push(plain(text, &[(v(d), Def), (v(a), Use)]));
            return;
        }
        // A number in a register is taken as a number only where the instruction carries it:
        // the register is there already, and to make the number again would cost more.
        let carried = |number: i64| match op {
            Op::And | Op::Or | Op::Xor => (-1..0x8000).contains(&number),
            _ => (-0x8000..0x8000).contains(&number),
        };
        let b = match number {
            Some(number) if matches!(b, Rhs::V(_)) && carried(number as i64) => Rhs::Imm(number as u32),
            _ => b,
        };
        let regs = |b: V| [(v(d), Def), (v(a), Use), (v(b), Use)];
        let two = [(v(d), Def), (v(a), Use)];
        let b = match b {
            Rhs::V(b) => {
                let text = match op {
                    Op::Add => "add\t{0},{1},{2}",
                    Op::Sub => "subf\t{0},{2},{1}",
                    Op::Mul => "mulld\t{0},{1},{2}",
                    Op::And => "and\t{0},{1},{2}",
                    Op::Or => "or\t{0},{1},{2}",
                    Op::Xor => "xor\t{0},{1},{2}",
                    Op::Shl => "sld\t{0},{1},{2}",
                    Op::Lshr => "srd\t{0},{1},{2}",
                    Op::Ashr => "srad\t{0},{1},{2}",
                };
                self.push(plain(text, &regs(b)));
                return;
            }
            // The 32 bits of the number with their sign carried up.
            Rhs::Imm(b) => i64::from(b as i32),
        };
        match op {
            Op::Shl | Op::Lshr | Op::Ashr => {
                let count = b & 63;
                if count == 0 {
                    self.copy(a, d);
                    return;
                }
                let name = match op {
                    Op::Shl => "sldi",
                    Op::Lshr => "srdi",
                    _ => "sradi",
                };
                self.push(plain(format!("{name}\t{{0}},{{1}},{count}"), &two));
            }
            Op::Add | Op::Sub => {
                let add = if op == Op::Sub { -b } else { b };
                if add == 0 {
                    self.copy(a, d);
                } else if fits16(add) {
                    self.push(plain(format!("addi\t{{0}},{{1}},{add}"), &two));
                } else {
                    self.through_r0(add, "add\t{0},{1},0", &two);
                }
            }
            Op::Mul if fits16(b) => self.push(plain(format!("mulli\t{{0}},{{1}},{b}"), &two)),
            Op::Mul => self.through_r0(b, "mulld\t{0},{1},0", &two),
            Op::And if b == 0xff => self.push(plain("clrldi\t{0},{1},56", &two)),
            Op::And if b == 0xffff => self.push(plain("clrldi\t{0},{1},48", &two)),
            Op::And if (0..0x1_0000).contains(&b) => self.push(plain(format!("andi.\t{{0}},{{1}},{b}"), &two)),
            Op::And if b == -1 => self.copy(a, d),
            Op::And => self.through_r0(b, "and\t{0},{1},0", &two),
            Op::Xor if b == -1 => self.push(plain("not\t{0},{1}", &two)),
            Op::Or | Op::Xor => {
                let (low, high, wide) = if op == Op::Or { ("ori", "oris", "or") } else { ("xori", "xoris", "xor") };
                if b == 0 {
                    self.copy(a, d);
                } else if (0..0x1_0000).contains(&b) {
                    self.push(plain(format!("{low}\t{{0}},{{1}},{b}"), &two));
                } else if b > 0 && b & 0xffff == 0 {
                    self.push(plain(format!("{high}\t{{0}},{{1}},{}", b >> 16), &two));
                } else if b > 0 {
                    self.push(plain(format!("{high}\t{{0}},{{1}},{}\n{low}\t{{0}},{{0}},{}", b >> 16, b & 0xffff), &two));
                } else {
                    self.through_r0(b, &format!("{wide}\t{{0}},{{1}},0"), &two);
                }
            }
        }
    }

    /// The instructions that set the condition register's first field by a comparison, and the
    /// bit of it, with the value it has, that means the condition holds.
    fn compare(&mut self, cond: Cond, a: V, b: Rhs) -> (Test, bool) {
        let signed = matches!(cond, Cond::Slt | Cond::Sle | Cond::Sgt | Cond::Sge);
        let unsigned = matches!(cond, Cond::Ult | Cond::Ule | Cond::Ugt | Cond::Uge);
        if !self.compare_words(unsigned, a, b) {
            self.compare_whole(signed, unsigned, a, b);
        }
        match cond {
            Cond::Eq => (Test::Eq, true),
            Cond::Ne => (Test::Eq, false),
            Cond::Slt | Cond::Ult => (Test::Lt, true),
            Cond::Sge | Cond::Uge => (Test::Lt, false),
            Cond::Sgt | Cond::Ugt => (Test::Gt, true),
            Cond::Sle | Cond::Ule => (Test::Gt, false),
        }
    }

    /// The number a second operand is, where it only ever is one.
    fn number_of(&self, b: Rhs) -> Option<i64> {
        match b {
            Rhs::Imm(b) => Some(i64::from(b as i32)),
            Rhs::V(b) => self.numbers.get(&b).map(|&number| number as i64),
        }
    }

    /// A register whose low word is a register's whole value, with whether that value is below
    /// two to the 32nd and whether it is the word with its sign carried up: what the register
    /// was widened from, or else the register itself where its whole is known.
    fn word(&self, a: V) -> Option<(V, bool, bool)> {
        match self.widened.get(&a) {
            Some(&(from, sign)) => Some((from, !sign, sign)),
            None => self.clean.get(&a).map(|&(zero, sign)| (a, zero, sign)),
        }
    }

    /// Compares the low words of two registers, where the whole of each is its word widened
    /// the same way. Two values below two to the 32nd compare as unsigned words whatever the
    /// condition; two with their signs carried up as signed words, or as unsigned words where
    /// the condition is of unsigned numbers.
    fn compare_words(&mut self, unsigned: bool, a: V, b: Rhs) -> bool {
        let Some((x, zero, sign)) = self.word(a) else { return false };
        if let Some(number) = self.number_of(b) {
            if (zero || sign && unsigned) && (0..0x1_0000).contains(&number) {
                self.push(plain(format!("cmplwi\t{{0}},{number}"), &[(v(x), Use)]));
            } else if sign && !unsigned && fits16(number) {
                self.push(plain(format!("cmpwi\t{{0}},{number}"), &[(v(x), Use)]));
            } else {
                return false;
            }
            return true;
        }
        let Rhs::V(b) = b else { return false };
        let Some((y, other_zero, other_sign)) = self.word(b) else { return false };
        let name = if zero && other_zero || sign && other_sign && unsigned {
            "cmplw"
        } else if sign && other_sign {
            "cmpw"
        } else {
            return false;
        };
        self.push(plain(format!("{name}\t{{0}},{{1}}"), &[(v(x), Use), (v(y), Use)]));
        true
    }

    fn compare_whole(&mut self, signed: bool, unsigned: bool, a: V, b: Rhs) {
        let name = if unsigned { "cmpld" } else { "cmpd" };
        match b {
            Rhs::V(b) => self.push(plain(format!("{name}\t{{0}},{{1}}"), &[(v(a), Use), (v(b), Use)])),
            Rhs::Imm(b) => {
                let b = i64::from(b as i32);
                let regs = [(v(a), Use)];
                // The number as a low half with its sign and what is left above it.
                let low = i64::from(b as i16);
                let high = (b - low) >> 16;
                // With the upper part taken off the register, the low half is left to compare
                // with. Equality does not mind the difference going round; an order needs the
                // register to be a 32-bit value, and an unsigned one that neither is negative.
                let (zero, sign) = self.clean.get(&a).copied().unwrap_or((false, false));
                let exact = match (signed, unsigned) {
                    (false, false) => true,
                    (true, _) => zero || sign,
                    (_, true) => zero && b >= 0,
                };
                if !unsigned && fits16(b) {
                    self.push(plain(format!("cmpdi\t{{0}},{b}"), &regs));
                } else if !signed && (0..0x1_0000).contains(&b) {
                    self.push(plain(format!("cmpldi\t{{0}},{b}"), &regs));
                } else if exact && low != 0 && fits16(-high) {
                    self.push(plain(format!("addis\t0,{{0}},{}\ncmpdi\t0,{low}", -high), &regs));
                } else {
                    self.through_r0(b, &format!("{name}\t{{0}},0"), &regs);
                }
            }
        }
    }

    /// The floating-point register whose bits without the sign a register holds, and whether
    /// it is a double: the bits of what the unit made of it without its sign, or its bits with
    /// the sign's masked off.
    fn magnitude(&self, a: V) -> Option<(V, bool)> {
        let narrow = |a: V| self.widened.get(&a).map_or(a, |&(from, _)| from);
        let a = narrow(a);
        if let Some(&without) = self.bits.get(&a) {
            let &x = self.absolutes.get(&without)?;
            return Some((x, self.class(x) == DOUBLE));
        }
        let &(whole, double) = self.cleared.get(&a)?;
        let &x = self.bits.get(&narrow(whole))?;
        (double == (self.class(x) == DOUBLE)).then_some((x, double))
    }

    /// A comparison as a flag, and the value of the flag where the comparison holds. The bits
    /// of a floating-point register without its sign are above those of infinity where it is a
    /// NaN and nowhere else, which the unit says of the register itself.
    fn leaf(&self, cond: Cond, a: V, b: Rhs) -> (Flag, bool) {
        if let Some((x, double)) = self.magnitude(a)
            && let Some(number) = self.number_of(b)
        {
            let infinity: i64 = if double { 0x7ff0_0000_0000_0000 } else { 0x7f80_0000 };
            match (cond, number.wrapping_sub(infinity)) {
                (Cond::Ugt | Cond::Sgt, 0) | (Cond::Uge | Cond::Sge, 1) => return (Flag::Ordered(x, x), false),
                (Cond::Ult | Cond::Slt, 1) | (Cond::Ule | Cond::Sle, 0) => return (Flag::Ordered(x, x), true),
                _ => {}
            }
        }
        (Flag::Ints(cond, a, b), true)
    }

    /// The instruction that last set the field, where nothing since has done anything but
    /// branch on it: the field is still as that instruction left it.
    fn settled(&self) -> Option<&MI> {
        let branches = |mi: &&MI| match mi.kind {
            Kind::CondJump { .. } => true,
            Kind::Plain => mi.regs.is_empty() && mi.text.starts_with('b') && mi.text.contains("\t.LK") && !mi.text.contains('\n'),
            _ => false,
        };
        self.out.iter().rev().find(|mi| !branches(mi))
    }

    /// Compares two floating-point registers, unless the field already has that comparison;
    /// says whether it has it the other way round.
    fn compare_floats(&mut self, a: V, b: V) -> bool {
        const TEXT: &str = "fcmpu\t0,{0},{1}";
        let has = |a: V, b: V| self.settled().is_some_and(|mi| mi.text == TEXT && mi.regs == [(v(a), Use), (v(b), Use)]);
        let (same, turned) = (has(a, b), has(b, a));
        if !same && !turned {
            self.push(plain(TEXT, &[(v(a), Use), (v(b), Use)]));
        }
        !same && turned
    }

    /// The instructions that set the condition register's first field by a flag that is a
    /// comparison, and the bit of it, with the value it has, that means the flag is one. A
    /// comparison the field still has is not made again.
    fn set(&mut self, flag: Flag) -> (Test, bool) {
        let (flag, sense) = match flag {
            Flag::Ints(cond, a, b) => self.leaf(cond, a, b),
            other => (other, true),
        };
        let (test, on) = match flag {
            Flag::Ints(cond, a, b) => {
                let before = self.out.len();
                let found = self.compare(cond, a, b);
                if self.out.len() == before + 1
                    && let Some(again) = self.out.pop()
                {
                    let same = self.settled().is_some_and(|mi| mi.kind == Kind::Plain && mi.text == again.text && mi.regs == again.regs);
                    if !same {
                        self.out.push(again);
                    }
                }
                found
            }
            // Where either is a NaN the field says only that: no other bit is set.
            Flag::Floats { gt: true, a, b } => (if self.compare_floats(a, b) { Test::Lt } else { Test::Gt }, true),
            Flag::Floats { gt: false, a, b } => {
                self.compare_floats(a, b);
                (Test::Eq, true)
            }
            Flag::Ordered(a, b) => {
                self.compare_floats(a, b);
                (Test::Un, false)
            }
            Flag::Not(_) | Flag::Either(..) | Flag::Both(..) | Flag::Same(_) => unreachable!("a flag made of flags is no comparison"),
        };
        (test, on == sense)
    }

    /// How many comparisons a flag is, through the flags it is made of, where a branch or a
    /// choice may make them for itself: few enough that making them at each is no more than
    /// making the flag.
    fn comparisons(&self, flag: V, depth: u32) -> Option<u32> {
        if depth == 0 {
            return None;
        }
        match *self.flags.get(&flag)? {
            Flag::Not(of) | Flag::Same(of) => self.comparisons(of, depth - 1),
            Flag::Either(x, y) | Flag::Both(x, y) => Some(self.comparisons(x, depth - 1)? + self.comparisons(y, depth - 1)?),
            _ => Some(1),
        }
    }

    fn fuses(&self, flag: V) -> bool {
        self.comparisons(flag, DEPTH).is_some_and(|count| count <= 6)
    }

    /// A label of the function's own, for a branch within a block.
    fn local(&mut self) -> To {
        self.locals += 1;
        To::Local(format!(".LK{}${}", self.name, self.locals))
    }

    fn branch(&mut self, test: Test, on: bool, to: &To) {
        match to {
            To::Block(to) => {
                let kind = Kind::CondJump { test, on, to: *to };
                self.push(MI { kind, text: String::new(), regs: Vec::new(), clobbers: 0, toc: None });
            }
            To::Local(label) => self.push(plain(format!("{}\t{label}", test.branch(on)), &[])),
        }
    }

    /// Goes to a place where the flag is `sense`, and on to the next instruction where it is
    /// not. Either of two flags is one where the first is or the second is, which is a branch
    /// for each; both are one only where the second is and the first was not zero, which is a
    /// branch past the second for the first. `after` is the label of the next instruction,
    /// where it has one.
    fn jump(&mut self, flag: V, sense: bool, to: &To, after: Option<&To>) {
        match self.flags[&flag] {
            Flag::Not(of) => self.jump(of, !sense, to, after),
            Flag::Same(of) => self.jump(of, sense, to, after),
            Flag::Either(x, y) | Flag::Both(x, y) => {
                if sense == matches!(self.flags[&flag], Flag::Either(..)) {
                    self.jump(x, sense, to, None);
                    self.jump(y, sense, to, after);
                } else {
                    let own = if after.is_none() { Some(self.local()) } else { None };
                    let past = after.or(own.as_ref()).expect("one of the two is there").clone();
                    self.jump(x, !sense, &past, None);
                    self.jump(y, sense, to, Some(&past));
                    if let Some(To::Local(label)) = own {
                        self.push(plain(format!("{label}:"), &[]));
                    }
                }
            }
            comparison => {
                let (test, on) = self.set(comparison);
                self.branch(test, on == sense, to);
            }
        }
    }

    /// The end of a block that goes to `then` where the flag is one and to `otherwise` where
    /// it is zero.
    fn fork(&mut self, flag: V, then: B, otherwise: B, place: &[usize], next: Option<B>) {
        let (yes, no) = (To::Block(place[then]), To::Block(place[otherwise]));
        if Some(then) == next {
            self.jump(flag, false, &no, Some(&yes));
        } else {
            // Past the branches is the jump to the other block, or that block.
            self.jump(flag, true, &yes, Some(&no));
            if Some(otherwise) != next {
                self.jump_to(place[otherwise]);
            }
        }
    }

    /// The branches that end a block by a bit of the field: to `then` where it is `on`.
    fn ends(&mut self, test: Test, on: bool, then: B, otherwise: B, place: &[usize], next: Option<B>) {
        if Some(then) == next {
            self.branch(test, !on, &To::Block(place[otherwise]));
        } else {
            self.branch(test, on, &To::Block(place[then]));
            if Some(otherwise) != next {
                self.jump_to(place[otherwise]);
            }
        }
    }

    fn memory(&mut self, load: bool, value: V, addr: V, off: i32, mem: Mem) {
        // The doubleword forms have no room for the low two bits of a displacement.
        let widened = self.signs.get(&value).copied().filter(|_| load);
        let value = widened.unwrap_or(value);
        let (name, fours) = match (mem, load) {
            (Mem::I16, true) if widened.is_some() => ("lha", false),
            (Mem::I32, true) if widened.is_some() => ("lwa", true),
            (Mem::I8, true) => ("lbz", false),
            (Mem::I16, true) => ("lhz", false),
            (Mem::I32, true) => ("lwz", false),
            (Mem::I64, true) => ("ld", true),
            (Mem::F32, true) => ("lfs", false),
            (Mem::F64, true) => ("lfd", false),
            (Mem::I8, false) => ("stb", false),
            (Mem::I16, false) => ("sth", false),
            (Mem::I32, false) => ("stw", false),
            (Mem::I64, false) => ("std", true),
            (Mem::F32, false) => ("stfs", false),
            (Mem::F64, false) => ("stfd", false),
        };
        if let Some(&(slot, at)) = self.places.get(&addr) {
            let kind = Kind::Stack(StackOp::Access(name, fours), Place::Slot(slot, at + off));
            let regs = vec![(v(value), if load { Def } else { Use })];
            self.push(MI { kind, text: String::new(), regs, clobbers: 0, toc: None });
            return;
        }
        if off == 0
            && let Some(&(a, b)) = self.sums.get(&addr)
        {
            let regs = [(v(value), if load { Def } else { Use }), (v(a), Use), (v(b), Use)];
            self.push(plain(format!("{name}x\t{{0}},{{1}},{{2}}"), &regs));
            return;
        }
        let regs = [(v(value), if load { Def } else { Use }), (v(addr), Use)];
        if fits16(i64::from(off)) && (!fours || off % 4 == 0) {
            self.push(plain(format!("{name}\t{{0}},{off}({{1}})"), &regs));
        } else {
            self.through_r0(i64::from(off), &format!("{name}x\t{{0}},{{1}},0"), &regs);
        }
    }

    fn call(&mut self, callee: &Callee, args: &[AbiVal], ret: Option<AbiVal>, variadic: bool) -> Result<(), Error> {
        let (pieces, slots) = self.target.arguments(args)?;
        self.frame.calls = true;
        self.frame.outgoing = self.frame.outgoing.max(slots);
        if slots > 4000 {
            return Err(Error::at(0, "a call with more arguments than an instruction's displacement reaches"));
        }
        let mut regs = Vec::new();
        // The doubleword of the argument list each is, from the stack pointer.
        let home = |piece: &super::Piece| super::HEADER + 8 * piece.slot;
        for piece in &pieces {
            let at = home(piece);
            let float = piece.class != INT;
            // A function of any number of arguments reads its floating-point ones where it
            // would read integers: in the list, and the first eight of the list are registers.
            let listed = piece.at == Where::Stack(piece.slot) || (variadic && float);
            if listed && !float {
                self.push(plain(format!("std\t{{0}},{at}(1)"), &[(v(piece.v), Use)]));
            } else if listed && piece.class == SINGLE && !variadic {
                // A single is the second half of its doubleword.
                self.push(plain(format!("stfs\t{{0}},{}(1)", at + 4), &[(v(piece.v), Use)]));
            } else if listed {
                self.push(plain(format!("stfd\t{{0}},{at}(1)"), &[(v(piece.v), Use)]));
            }
        }
        for piece in &pieces {
            if let Where::Reg(reg) = piece.at {
                self.push(copy(piece.class, v(piece.v), Reg::P(reg)));
                regs.push((Reg::P(reg), Use));
            }
            if variadic && piece.class != INT && piece.slot < ARG_REGS {
                let reg = Reg::P(3 + piece.slot as u8);
                self.push(plain(format!("ld\t{{0}},{}(1)", home(piece)), &[(reg, Def)]));
                regs.push((reg, Use));
            }
        }
        let result = ret.map(|ret| self.target.result(ret)).transpose()?;
        let text = match callee {
            // The linker puts the callee's table of contents back in the `nop` where the
            // callee is in another module.
            Callee::Symbol(name) => format!("bl\t{name}\nnop"),
            // A pointer to a function is the address of its descriptor: the code, the table
            // of contents, and the environment.
            Callee::Register(target) => {
                regs.insert(0, (v(*target), Use));
                "std\t2,40(1)\nld\t0,0({0})\nmtctr\t0\nld\t2,8({0})\nld\t11,16({0})\nbctrl\nld\t2,40(1)".to_owned()
            }
        };
        if let Some(Where::Reg(reg)) = result.as_ref().map(|piece| piece.at) {
            regs.push((Reg::P(reg), Def));
        }
        self.push(MI { kind: Kind::Plain, text, regs, clobbers: CALLER_SAVED, toc: None });
        if let Some(piece) = result {
            let Where::Reg(reg) = piece.at else { unreachable!("a result is in a register") };
            self.push(copy(piece.class, Reg::P(reg), v(piece.v)));
        }
        Ok(())
    }

    /// An inline assembly: its text with the operands written in, as one group. A register
    /// the constraints name is moved into before and out of after.
    fn assembly(&mut self, text: &str, operands: &[AsmOperand], clobbers: &[String]) -> Result<(), Error> {
        let refuse = |what: String| Error::at(0, format!("inline assembly {what}"));
        let mut regs: Vec<(Reg, Role)> = Vec::new();
        // What each operand is in the text.
        let mut fields: Vec<String> = Vec::new();
        let mut after: Vec<MI> = Vec::new();
        let mut destroyed = 0u64;
        for operand in operands {
            match &operand.place {
                AsmPlace::Number(value) => fields.push(value.to_string()),
                AsmPlace::Tied(to) => {
                    let field = fields.get(*to).cloned().ok_or_else(|| refuse("with an operand tied to a later one".to_owned()))?;
                    fields.push(field);
                }
                AsmPlace::Fixed(name) => {
                    let reg = named(name).ok_or_else(|| refuse(format!("with an operand in `{name}`")))?;
                    let float = reg >= FPR;
                    for value in operand.read.iter().chain(&operand.written) {
                        if (self.class(*value) != INT) != float {
                            return Err(refuse(format!("with an operand in `{name}` that is of the other kind of register")));
                        }
                    }
                    if let Some(read) = operand.read {
                        self.push(copy(self.class(read), v(read), Reg::P(reg)));
                        regs.push((Reg::P(reg), Use));
                    }
                    if let Some(written) = operand.written {
                        regs.push((Reg::P(reg), Def));
                        after.push(copy(self.class(written), Reg::P(reg), v(written)));
                        destroyed |= 1 << reg;
                    }
                    fields.push((reg % FPR).to_string());
                }
                AsmPlace::Any => {
                    let named = match (operand.read, operand.written) {
                        (Some(read), None) => (v(read), Use),
                        (None, Some(written)) => (v(written), if operand.early { Tmp } else { Def }),
                        (Some(read), Some(written)) => {
                            self.copy(read, written);
                            (v(written), UseDef)
                        }
                        (None, None) => return Err(refuse("with an operand that is neither read nor written".to_owned())),
                    };
                    fields.push(format!("{{{}}}", regs.len()));
                    regs.push(named);
                }
            }
        }
        let mut mask = 0u64;
        for name in clobbers {
            match name.as_str() {
                // The text calls: the link register is saved, and the callee has the frame's
                // header to write in.
                "lr" => {
                    self.frame.calls = true;
                }
                // Nothing of these lives from one instruction to the next.
                "ctr" | "xer" | "memory" | "cc" | "cr0" | "cr1" | "cr5" | "cr6" | "cr7" => {}
                // No value of a function's is ever in the vector unit, but the registers of it
                // that a function keeps for its caller are not saved.
                _ if name.strip_prefix('v').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| n < 20) => {}
                _ => match named(name) {
                    Some(reg) if ![1, 2, 13].contains(&reg) => mask |= 1 << reg,
                    _ => return Err(refuse(format!("that destroys `{name}`"))),
                },
            }
        }
        self.frame.saved |= (mask | destroyed) & CALLEE_SAVED;
        // The text may write such a register before it has read its operands: none is in one.
        regs.extend((0..64).filter(|unit| mask >> unit & 1 != 0).map(|unit| (Reg::P(unit), Tmp)));
        let text = self.assembly_text(text, &fields)?;
        if !text.is_empty() {
            self.push(MI { kind: Kind::Plain, text, regs, clobbers: 0, toc: None });
        } else if !regs.is_empty() {
            // No instruction, and still the place where the registers are read and written.
            self.push(MI { kind: Kind::Plain, text: String::new(), regs, clobbers: 0, toc: None });
        }
        self.out.extend(after);
        Ok(())
    }

    /// The text of an inline assembly as lines of the assembler: `$0` and `${0}` are the
    /// operands, `$$` is a dollar, a `;` or a line's end ends a statement, and a label that is
    /// a number, with `1b` and `1f` for the nearest one before and after, gets a name of its own.
    fn assembly_text(&mut self, text: &str, fields: &[String]) -> Result<String, Error> {
        let refuse = |what: &str| Error::at(0, format!("inline assembly {what}"));
        let mut written = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '$' => {
                    let mut digits = String::new();
                    match chars.peek() {
                        Some('$') => {
                            chars.next();
                            written.push('$');
                            continue;
                        }
                        Some('{') => {
                            chars.next();
                            let inner: String = chars.by_ref().take_while(|&c| c != '}').collect();
                            if inner.contains(':') {
                                return Err(refuse("with an operand written with a modifier"));
                            }
                            digits = inner;
                        }
                        _ => {
                            while let Some(digit) = chars.peek().filter(|c| c.is_ascii_digit()) {
                                digits.push(*digit);
                                chars.next();
                            }
                        }
                    }
                    let field = digits.parse::<usize>().ok().and_then(|n| fields.get(n));
                    written.push_str(field.ok_or_else(|| refuse("whose text names an operand it does not have"))?);
                }
                '{' | '}' => return Err(refuse("with a brace in its text")),
                _ => written.push(c),
            }
        }
        // The statements: each one's labels, and what follows them.
        let mut statements: Vec<(Vec<String>, String)> = Vec::new();
        for line in written.split('\n') {
            let line = line.split('#').next().unwrap_or("");
            for statement in line.split(';') {
                let mut rest = statement.trim();
                let mut labels = Vec::new();
                while let Some((head, tail)) = rest.split_once(':') {
                    let head = head.trim();
                    if head.is_empty() || !head.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$') {
                        break;
                    }
                    labels.push(head.to_owned());
                    rest = tail.trim();
                }
                if !labels.is_empty() || !rest.is_empty() {
                    statements.push((labels, rest.to_owned()));
                }
            }
        }
        self.assemblies += 1;
        let serial = self.assemblies;
        let numeric = |label: &str| label.chars().all(|c| c.is_ascii_digit());
        // Each definition of a numbered label: the statement, the number, and its own name.
        let mut defined: Vec<(usize, String, String)> = Vec::new();
        for (at, (labels, _)) in statements.iter().enumerate() {
            for label in labels.iter().filter(|label| numeric(label)) {
                let own = format!(".LA{}${serial}${label}${}", self.name, defined.len());
                defined.push((at, label.clone(), own));
            }
        }
        let mut lines = Vec::new();
        for (at, (labels, rest)) in statements.iter().enumerate() {
            for label in labels {
                let own = defined.iter().find(|(place, number, _)| *place == at && number == label);
                lines.push(format!("{}:", own.map_or(label, |(.., own)| own)));
            }
            if rest.is_empty() {
                continue;
            }
            // A word of the operands that is a number and `b` or `f` is a label's.
            let mut line = String::new();
            let mut word = String::new();
            let flush = |word: &mut String, line: &mut String| {
                let target = word.strip_suffix(['b', 'f']).filter(|digits| !digits.is_empty() && numeric(digits)).and_then(|digits| {
                    if word.ends_with('b') {
                        // A label on this statement is before its instruction.
                        defined.iter().rev().find(|(place, number, _)| *place <= at && number == digits)
                    } else {
                        defined.iter().find(|(place, number, _)| *place > at && number == digits)
                    }
                });
                line.push_str(target.map_or(word.as_str(), |(.., own)| own));
                word.clear();
            };
            for c in rest.chars() {
                if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$' {
                    word.push(c);
                } else {
                    flush(&mut word, &mut line);
                    line.push(c);
                }
            }
            flush(&mut word, &mut line);
            lines.push(line);
        }
        Ok(lines.join("\n"))
    }

    fn inst(&mut self, inst: &Inst) -> Result<(), Error> {
        match inst {
            Inst::Const(d, value) => self.push(plain(number("{0}", u64::from(*value)).join("\n"), &[(v(*d), Def)])),
            Inst::Const64(d, value) => self.push(plain(number("{0}", *value).join("\n"), &[(v(*d), Def)])),
            Inst::FConst(d, bits) => {
                let mut lines = number("0", u64::from(*bits));
                lines.push("stw\t0,{T}(1)\nlfs\t{0},{T}(1)".to_owned());
                self.through(lines.join("\n"), &[(v(*d), Def)]);
            }
            Inst::DConst(d, bits) => {
                let mut lines = number("0", *bits);
                lines.push("std\t0,{T}(1)\nlfd\t{0},{T}(1)".to_owned());
                self.through(lines.join("\n"), &[(v(*d), Def)]);
            }
            Inst::Addr(d, symbol, addend) => {
                let text = "addis\t{0},2,{A}@toc@ha\nld\t{0},{A}@toc@l({0})";
                let toc = Some((symbol.clone(), i64::from(*addend)));
                self.push(MI { kind: Kind::Plain, text: text.to_owned(), regs: vec![(v(*d), Def)], clobbers: 0, toc });
            }
            Inst::Frame(d, ..) if self.places.contains_key(d) && !self.made.contains(d) => {}
            Inst::Frame(d, slot, off) => {
                let kind = Kind::Stack(StackOp::Addr, Place::Slot(*slot, *off));
                self.push(MI { kind, text: String::new(), regs: vec![(v(*d), Def)], clobbers: 0, toc: None });
            }
            Inst::EntrySp(d) => {
                let kind = Kind::Stack(StackOp::Addr, Place::Entry);
                self.push(MI { kind, text: String::new(), regs: vec![(v(*d), Def)], clobbers: 0, toc: None });
            }
            Inst::Trap => self.push(plain("trap", &[])),
            // A number is put where it goes, where that takes no more instructions than
            // putting it in a register of its own and moving it: one instruction makes it, or
            // this copy is all that reads it and is in the block that makes it.
            Inst::Copy(d, s)
                if self
                    .numbers
                    .get(s)
                    .is_some_and(|&value| number("0", value).len() == 1 || self.reads.get(s) == Some(&1) && self.near.contains(s)) =>
            {
                self.push(plain(number("{0}", self.numbers[s]).join("\n"), &[(v(*d), Def)]));
            }
            Inst::Copy(d, s) => self.copy(*s, *d),
            Inst::Cmp(_, d, ..)
            | Inst::FCmp { dst: d, .. }
            | Inst::Bin(_, d, ..)
            | Inst::Ext { dst: d, .. }
            | Inst::Select { dst: d, .. }
                if self.unmade.contains(d) => {}
            // A flag that is another as it is, or its opposite, is made of that one's register.
            Inst::Cmp(_, d, ..) | Inst::Bin(_, d, ..) | Inst::Ext { dst: d, .. } if matches!(self.flags.get(d), Some(Flag::Same(_))) => {
                let Flag::Same(of) = self.flags[d] else { unreachable!("it was matched") };
                self.copy(of, *d);
            }
            Inst::Cmp(_, d, ..) if matches!(self.flags.get(d), Some(Flag::Not(_))) => {
                let Flag::Not(of) = self.flags[d] else { unreachable!("it was matched") };
                self.push(plain("xori\t{0},{1},1", &[(v(*d), Def), (v(of), Use)]));
            }
            Inst::Bin(op, d, a, b) => self.bin(*op, *d, *a, *b),
            Inst::AddWide { sub, lo, hi, alo, ahi, blo, bhi } => {
                // The low word is written while the high ones are still to be read.
                let text = if *sub { "subfc\t{0},{3},{2}\nsubfe\t{1},{5},{4}" } else { "addc\t{0},{2},{3}\nadde\t{1},{4},{5}" };
                self.push(plain(text, &[(v(*lo), Tmp), (v(*hi), Def), (v(*alo), Use), (v(*blo), Use), (v(*ahi), Use), (v(*bhi), Use)]));
            }
            Inst::MulWide { signed, lo, hi, a, b } => {
                let name = if *signed { "mulhd" } else { "mulhdu" };
                let text = format!("{name}\t{{0}},{{2}},{{3}}\nmulld\t{{1}},{{2}},{{3}}");
                self.push(plain(text, &[(v(*hi), Tmp), (v(*lo), Def), (v(*a), Use), (v(*b), Use)]));
            }
            Inst::Div { signed, dst, a, b } => {
                let name = if *signed { "divd" } else { "divdu" };
                self.push(plain(format!("{name}\t{{0}},{{1}},{{2}}"), &[(v(*dst), Def), (v(*a), Use), (v(*b), Use)]));
            }
            Inst::Clz { dst, src, bits } => {
                let name = if *bits == 32 { "cntlzw" } else { "cntlzd" };
                self.push(plain(format!("{name}\t{{0}},{{1}}"), &[(v(*dst), Def), (v(*src), Use)]));
            }
            // What is already a word widened the way asked is only moved, and what was loaded
            // with its sign for this is there.
            Inst::Ext { dst, src, bits: 32, signed }
                if self.clean.get(src).is_some_and(|&(zero, sign)| if *signed { sign } else { zero }) =>
            {
                self.copy(*src, *dst);
            }
            Inst::Ext { dst, .. } if self.loaded.contains(dst) => {}
            Inst::Ext { dst, src, bits, signed } => {
                let text = match (signed, bits) {
                    (false, bits) => format!("clrldi\t{{0}},{{1}},{}", 64 - u32::from(*bits)),
                    (true, 8) => "extsb\t{0},{1}".to_owned(),
                    (true, 16) => "extsh\t{0},{1}".to_owned(),
                    (true, _) => "extsw\t{0},{1}".to_owned(),
                };
                self.push(plain(text, &[(v(*dst), Def), (v(*src), Use)]));
            }
            Inst::Cmp(cond, d, a, b) => {
                let (test, on) = self.set(Flag::Ints(*cond, *a, *b));
                let text = format!("li\t{{0}},1\n{}\t{{U}}\nli\t{{0}},0\n{{U}}:", test.branch(on));
                self.push(plain(text, &[(v(*d), Def)]));
            }
            Inst::FCmp { gt, dst, a, b } => {
                // Where either is a NaN the field says only that, and neither branch goes.
                let test = if *gt { Test::Gt } else { Test::Eq };
                let text = format!("fcmpu\t0,{{1}},{{2}}\nli\t{{0}},1\n{}\t{{U}}\nli\t{{0}},0\n{{U}}:", test.branch(true));
                self.push(plain(text, &[(v(*dst), Tmp), (v(*a), Use), (v(*b), Use)]));
            }
            Inst::Select { dst, cond, a, b } => {
                // A number that is one instruction is put where it is chosen into.
                let short = |value: &u64| number("0", *value).len() == 1;
                let (one, other) = (self.numbers.get(a).copied().filter(short), self.numbers.get(b).copied().filter(short));
                match other {
                    Some(value) => self.push(plain(number("{0}", value).join("\n"), &[(v(*dst), Def)])),
                    None => self.copy(*b, *dst),
                }
                let (take, mut regs) = match one {
                    Some(value) => (number("{0}", value).join("\n"), vec![(v(*dst), UseDef)]),
                    None if self.class(*dst) == INT => ("mr\t{0},{1}".to_owned(), vec![(v(*dst), UseDef), (v(*a), Use)]),
                    None => ("fmr\t{0},{1}".to_owned(), vec![(v(*dst), UseDef), (v(*a), Use)]),
                };
                if self.fuses(*cond) {
                    let past = self.local();
                    self.jump(*cond, false, &past, None);
                    self.push(plain(take, &regs));
                    if let To::Local(label) = past {
                        self.push(plain(format!("{label}:"), &[]));
                    }
                } else {
                    let text = format!("cmpdi\t{{{}}},0\nbeq\t{{U}}\n{take}\n{{U}}:", regs.len());
                    regs.push((v(*cond), Use));
                    self.push(plain(text, &regs));
                }
            }
            Inst::Load { dst, addr, off, mem } => self.memory(true, *dst, *addr, *off, *mem),
            Inst::Store { src, addr, off, mem } => self.memory(false, *src, *addr, *off, *mem),
            Inst::FBin(op, d, a, b) => {
                let name = match op {
                    FOp::Add => "fadd",
                    FOp::Sub => "fsub",
                    FOp::Mul => "fmul",
                    FOp::Div => "fdiv",
                };
                let single = if self.class(*d) == SINGLE { "s" } else { "" };
                self.push(plain(format!("{name}{single}\t{{0}},{{1}},{{2}}"), &[(v(*d), Def), (v(*a), Use), (v(*b), Use)]));
            }
            Inst::Fma { dst, a, b, c } => {
                let name = if self.class(*dst) == SINGLE { "fmadds" } else { "fmadd" };
                let regs = [(v(*dst), Def), (v(*a), Use), (v(*b), Use), (v(*c), Use)];
                self.push(plain(format!("{name}\t{{0}},{{1}},{{2}},{{3}}"), &regs));
            }
            Inst::FNeg(d, s) => self.push(plain("fneg\t{0},{1}", &[(v(*d), Def), (v(*s), Use)])),
            Inst::FAbs(d, s) => self.push(plain("fabs\t{0},{1}", &[(v(*d), Def), (v(*s), Use)])),
            Inst::Conv(conv, d, s) => {
                let regs = [(v(*d), Def), (v(*s), Use)];
                let double = self.class(*d) == DOUBLE || self.class(*s) == DOUBLE;
                match conv {
                    // The unit converts a 64-bit integer to a double; a single is that double
                    // rounded again.
                    Conv::FromInt => {
                        let round = if self.class(*d) == SINGLE { "\nfrsp\t{0},{0}" } else { "" };
                        self.through(format!("std\t{{1}},{{T}}(1)\nlfd\t{{0}},{{T}}(1)\nfcfid\t{{0}},{{0}}{round}"), &regs);
                    }
                    Conv::ToInt => self.through("fctidz\t0,{1}\nstfd\t0,{T}(1)\nld\t{0},{T}(1)", &regs),
                    // A register holds a single as the double it is.
                    Conv::Widen => self.push(plain("fmr\t{0},{1}", &regs)),
                    Conv::Narrow => self.push(plain("frsp\t{0},{1}", &regs)),
                    Conv::Bits if double => self.through(BITS_DOUBLE, &regs),
                    Conv::Bits => self.through(BITS_SINGLE, &regs),
                    Conv::FromBits if double => self.through("std\t{1},{T}(1)\nlfd\t{0},{T}(1)", &regs),
                    Conv::FromBits => self.through("stw\t{1},{T}(1)\nlfs\t{0},{T}(1)", &regs),
                }
            }
            Inst::DBits { .. } | Inst::BitsD { .. } => return Err(Error::at(0, "a double as two registers on a 64-bit processor")),
            Inst::Call { callee, args, ret, variadic } => self.call(callee, args, *ret, *variadic)?,
            Inst::Asm { text, operands, clobbers } => self.assembly(text, operands, clobbers)?,
        }
        Ok(())
    }

    fn jump_to(&mut self, to: usize) {
        self.push(MI { kind: Kind::Jump(to), text: String::new(), regs: Vec::new(), clobbers: 0, toc: None });
    }

    /// The end of a block; `next` is the block laid out after it.
    fn term(&mut self, term: &Term, place: &[usize], next: Option<B>) -> Result<(), Error> {
        match term {
            Term::Jump(to) => {
                if Some(*to) != next {
                    self.jump_to(place[*to]);
                }
            }
            // A flag that is tested for being zero or not is the comparisons it stands for.
            Term::Br(Cond::Ne, flag, Rhs::Imm(0), then, otherwise) if self.fuses(*flag) => {
                self.fork(*flag, *then, *otherwise, place, next);
            }
            Term::Br(Cond::Eq, flag, Rhs::Imm(0), then, otherwise) if self.fuses(*flag) => {
                self.fork(*flag, *otherwise, *then, place, next);
            }
            Term::Br(cond, a, b, then, otherwise) => {
                let (test, on) = self.set(Flag::Ints(*cond, *a, *b));
                self.ends(test, on, *then, *otherwise, place, next);
            }
            Term::Ret(value) => {
                let mut regs = Vec::new();
                if let Some(value) = value {
                    let piece = self.target.result(*value)?;
                    let Where::Reg(reg) = piece.at else { unreachable!("a result is in a register") };
                    self.push(copy(piece.class, v(piece.v), Reg::P(reg)));
                    regs.push((Reg::P(reg), Use));
                }
                self.push(MI { kind: Kind::Ret, text: String::new(), regs, clobbers: 0, toc: None });
            }
            Term::Unreachable => {}
        }
        Ok(())
    }
}

impl Test {
    /// The name of the branch that goes where the bit has the value `on`.
    pub(super) fn branch(self, on: bool) -> &'static str {
        match (self, on) {
            (Test::Lt, true) => "blt",
            (Test::Lt, false) => "bge",
            (Test::Gt, true) => "bgt",
            (Test::Gt, false) => "ble",
            (Test::Eq, true) => "beq",
            (Test::Eq, false) => "bne",
            (Test::Un, true) => "bun",
            (Test::Un, false) => "bnu",
        }
    }
}

pub(super) fn select(target: PowerPc64, func: &Func) -> Result<Selected, Error> {
    let classes: Vec<u8> = func
        .classes
        .iter()
        .map(|class| match class {
            Class::I => INT,
            Class::F => SINGLE,
            Class::D => DOUBLE,
        })
        .collect();
    let (mut places, mut made) = (HashMap::new(), HashSet::new());
    let mut writes: HashMap<V, u32> = HashMap::new();
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        if let Inst::Frame(d, slot, off) = *inst {
            places.insert(d, (slot, off));
        }
        inst.regs(&mut |_| {}, &mut |v| *writes.entry(v).or_default() += 1);
        match inst {
            Inst::Load { .. } => {}
            Inst::Store { src, .. } => {
                made.insert(*src);
            }
            _ => inst.regs(
                &mut |v| {
                    made.insert(v);
                },
                &mut |_| {},
            ),
        }
    }
    places.retain(|d, _| writes[d] == 1);
    for block in &func.blocks {
        let mut note = |v: V| {
            made.insert(v);
        };
        match &block.term {
            Term::Br(_, a, b, ..) => {
                note(*a);
                if let Rhs::V(b) = b {
                    note(*b);
                }
            }
            Term::Ret(Some(value)) => value.each(&mut note),
            _ => {}
        }
    }
    let once = |v: V| writes.get(&v) == Some(&1);
    let mut numbers = HashMap::new();
    // The numbers copied in the block that makes them: one made before a loop and copied
    // within it is made once, and making it at the copy would make it on every pass.
    let mut near = HashSet::new();
    for block in &func.blocks {
        let mut here = HashSet::new();
        for inst in &block.insts {
            match *inst {
                Inst::Const(d, number) if once(d) => {
                    numbers.insert(d, u64::from(number));
                    here.insert(d);
                }
                Inst::Const64(d, number) if once(d) => {
                    numbers.insert(d, number);
                    here.insert(d);
                }
                Inst::Copy(_, s) if here.contains(&s) => {
                    near.insert(s);
                }
                _ => {}
            }
        }
    }
    let mut params = HashSet::new();
    for param in &func.params {
        param.each(&mut |v| {
            params.insert(v);
        });
    }
    // A parameter is written once too, if no instruction writes it.
    let steady = |v: V| if params.contains(&v) { !writes.contains_key(&v) } else { once(v) };
    let number_of = |b: Rhs| match b {
        Rhs::Imm(b) => Some(i64::from(b as i32) as u64),
        Rhs::V(b) => numbers.get(&b).copied(),
    };
    let steady_rhs = |b: Rhs| match b {
        Rhs::V(b) => steady(b),
        Rhs::Imm(_) => true,
    };
    let (mut shifted, mut unshifted, mut masks, mut offsets) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
    let (mut bits, mut absolutes, mut cleared) = (HashMap::new(), HashMap::new(), HashMap::new());
    let mut clean: HashMap<V, (bool, bool)> = HashMap::new();
    let mut flags: HashMap<V, Flag> = HashMap::new();
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        // What the whole of the register written is known to be.
        let mut known = None;
        match *inst {
            Inst::Bin(Op::Shl, d, s, Rhs::Imm(by)) if once(d) && steady(s) && by < 64 => {
                shifted.insert(d, (s, by));
            }
            Inst::Bin(Op::Add, d, a, Rhs::V(b)) if once(d) => {
                if let Some(&number) = numbers.get(&b) {
                    offsets.insert(d, (a, number));
                } else if let Some(&number) = numbers.get(&a) {
                    offsets.insert(d, (b, number));
                }
            }
            Inst::Bin(Op::And, d, a, b) => {
                let (mask, of) = match (number_of(b), b) {
                    (None, Rhs::V(b)) => (numbers.get(&a).copied(), b),
                    (mask, _) => (mask, a),
                };
                known = mask.filter(|&mask| mask <= 0xffff_ffff).map(|mask| (d, (true, mask <= 0x7fff_ffff)));
                if once(d) && steady(of) && matches!(mask, Some(0x7fff_ffff | 0x7fff_ffff_ffff_ffff)) {
                    cleared.insert(d, (of, mask != Some(0x7fff_ffff)));
                }
                if let Some(mask) = mask
                    && once(d)
                    && steady(of)
                {
                    masks.insert(d, (of, mask));
                }
            }
            Inst::Bin(Op::Lshr, d, s, Rhs::Imm(by)) if by < 64 => {
                if once(d) && steady(s) {
                    unshifted.insert(d, (s, by));
                }
                if by >= 32 {
                    known = Some((d, (true, by > 32)));
                }
            }
            Inst::Bin(Op::Ashr, d, _, Rhs::Imm(by)) if (32..64).contains(&by) => known = Some((d, (false, true))),
            Inst::Load { dst, mem: Mem::I8 | Mem::I16, .. } => known = Some((dst, (true, true))),
            Inst::Load { dst, mem: Mem::I32, .. } => known = Some((dst, (true, false))),
            Inst::Ext { dst, src, bits, signed } => {
                known = Some((dst, (!signed, signed || bits < 32)));
                if !signed && once(dst) && steady(src) {
                    masks.insert(dst, (src, (1 << bits) - 1));
                }
            }
            Inst::Conv(Conv::Bits, d, s) => {
                if classes[s as usize] == SINGLE {
                    known = Some((d, (true, false)));
                }
                if once(d) && steady(s) {
                    bits.insert(d, s);
                }
            }
            Inst::FAbs(d, s) if once(d) && steady(s) => {
                absolutes.insert(d, s);
            }
            Inst::Cmp(cond, d, a, b) => {
                known = Some((d, (true, true)));
                if once(d) && steady(a) && steady_rhs(b) {
                    flags.insert(d, Flag::Ints(cond, a, b));
                }
            }
            Inst::FCmp { gt, dst, a, b } => {
                known = Some((dst, (true, true)));
                if once(dst) && steady(a) && steady(b) {
                    flags.insert(dst, Flag::Floats { gt, a, b });
                }
            }
            _ => {}
        }
        if let Some((d, known)) = known
            && once(d)
        {
            clean.insert(d, known);
        }
    }
    let mut widened = HashMap::new();
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        let (d, s, signed) = match *inst {
            Inst::Ext { dst, src, bits: 32, signed } => (dst, src, signed),
            Inst::Bin(Op::And, d, s, Rhs::V(mask)) if numbers.get(&mask) == Some(&0xffff_ffff) => (d, s, false),
            // What was shifted left by 32 bits and is shifted back is the low word widened.
            Inst::Bin(op @ (Op::Lshr | Op::Ashr), d, s, Rhs::Imm(32)) => match shifted.get(&s) {
                Some(&(from, 32)) => (d, from, op == Op::Ashr),
                _ => continue,
            },
            _ => continue,
        };
        if once(d) && steady(s) {
            widened.insert(d, (s, signed));
        }
    }
    // The flags that are made of other flags; one may be written before what it is made of.
    let mut composed: HashSet<V> = HashSet::new();
    loop {
        let mut more = Vec::new();
        for inst in func.blocks.iter().flat_map(|block| &block.insts) {
            // A flag is made of what was a flag before this round, so that none is made of
            // itself.
            let is = |v: V| flags.contains_key(&v);
            let one = |b: Rhs| number_of(b) == Some(1);
            let (d, flag) = match *inst {
                Inst::Cmp(Cond::Ne, d, a, Rhs::Imm(0)) if is(a) => (d, Flag::Same(a)),
                Inst::Cmp(Cond::Eq, d, a, Rhs::Imm(0)) if is(a) => (d, Flag::Not(a)),
                Inst::Bin(Op::Xor, d, a, b) if is(a) && one(b) => (d, Flag::Not(a)),
                Inst::Bin(Op::And, d, a, b) if is(a) && one(b) => (d, Flag::Same(a)),
                Inst::Bin(Op::Or, d, a, Rhs::V(b)) if is(a) && is(b) => (d, Flag::Either(a, b)),
                // Each of two registers equal to itself is the two ordered, which is one
                // comparison of them.
                Inst::Bin(Op::And, d, a, Rhs::V(b)) if is(a) && is(b) => match (flags[&a], flags[&b]) {
                    (Flag::Floats { gt: false, a: x, b: same }, Flag::Floats { gt: false, a: y, b: also }) if x == same && y == also => {
                        (d, Flag::Ordered(x, y))
                    }
                    _ => (d, Flag::Both(a, b)),
                },
                Inst::Ext { dst, src, .. } if is(src) => (dst, Flag::Same(src)),
                // A choice between one and a flag, or between a flag and zero, is how either
                // of two and both of two are written where the second must not be looked at
                // before the first.
                Inst::Select { dst, cond, a, b } if is(cond) && is(b) && numbers.get(&a) == Some(&1) => (dst, Flag::Either(cond, b)),
                Inst::Select { dst, cond, a, b } if is(cond) && is(a) && numbers.get(&b) == Some(&0) => (dst, Flag::Both(cond, a)),
                _ => continue,
            };
            if once(d) && !composed.contains(&d) {
                more.push((d, flag));
            }
        }
        if more.is_empty() {
            break;
        }
        composed.extend(more.iter().map(|&(d, _)| d));
        flags.extend(more);
    }
    let mut sums = HashMap::new();
    let mut reads: HashMap<V, u32> = HashMap::new();
    for block in &func.blocks {
        for inst in &block.insts {
            inst.regs(&mut |v| *reads.entry(v).or_default() += 1, &mut |_| {});
            match *inst {
                Inst::Bin(Op::Add, d, a, Rhs::V(b)) if once(d) && steady(a) && steady(b) => {
                    if !numbers.contains_key(&a) && !numbers.contains_key(&b) {
                        sums.insert(d, (a, b));
                    }
                }
                _ => {}
            }
        }
        let mut read = |v: V| *reads.entry(v).or_default() += 1;
        match &block.term {
            Term::Br(_, a, b, ..) => {
                read(*a);
                if let Rhs::V(b) = b {
                    read(*b);
                }
            }
            Term::Ret(Some(value)) => value.each(&mut read),
            _ => {}
        }
    }
    let mut loads: HashMap<V, Mem> = HashMap::new();
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        if let Inst::Load { dst, mem, .. } = *inst
            && once(dst)
            && reads.get(&dst) == Some(&1)
        {
            loads.insert(dst, mem);
        }
    }
    let (mut signs, mut loaded) = (HashMap::new(), HashSet::new());
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        if let Inst::Ext { dst, src, bits, signed: true } = *inst
            && once(dst)
            && matches!((loads.get(&src), bits), (Some(Mem::I16), 16) | (Some(Mem::I32), 32))
        {
            signs.insert(src, dst);
            loaded.insert(dst);
            widened.remove(&dst);
        }
    }
    let frame = Frame::default();
    let mut sel = Sel {
        target,
        name: &func.name,
        out: Vec::new(),
        classes,
        frame,
        assemblies: 0,
        locals: 0,
        places,
        made,
        numbers,
        widened,
        sums,
        flags,
        unmade: HashSet::new(),
        bits,
        absolutes,
        cleared,
        clean,
        shifted,
        unshifted,
        masks,
        offsets,
        reads,
        near,
        signs,
        loaded,
    };
    // A flag is made where something reads its register: anything but a branch or a choice
    // that compares for itself, and a flag made of it that is not made either.
    let mut needed: HashSet<V> = HashSet::new();
    loop {
        let before = needed.len();
        for block in &func.blocks {
            for inst in &block.insts {
                let written = match inst {
                    Inst::Cmp(_, d, ..) | Inst::Bin(_, d, ..) | Inst::Ext { dst: d, .. } | Inst::Select { dst: d, .. } => Some(d),
                    _ => None,
                };
                if written.is_some_and(|d| composed.contains(d) && !needed.contains(d)) {
                    continue;
                }
                let chooses = match inst {
                    Inst::Select { cond, a, b, .. } if a != cond && b != cond && sel.fuses(*cond) => Some(*cond),
                    _ => None,
                };
                inst.regs(
                    &mut |v| {
                        if Some(v) != chooses && sel.flags.contains_key(&v) {
                            needed.insert(v);
                        }
                    },
                    &mut |_| {},
                );
            }
            let mut read = |v: V| {
                if sel.flags.contains_key(&v) {
                    needed.insert(v);
                }
            };
            match &block.term {
                Term::Br(Cond::Eq | Cond::Ne, flag, Rhs::Imm(0), ..) if sel.fuses(*flag) => {}
                Term::Br(_, a, b, ..) => {
                    read(*a);
                    if let Rhs::V(b) = b {
                        read(*b);
                    }
                }
                Term::Ret(Some(value)) => value.each(&mut read),
                _ => {}
            }
        }
        if needed.len() == before {
            break;
        }
    }
    sel.unmade = sel.flags.keys().copied().filter(|d| !needed.contains(d)).collect();
    // The place of each block in the layout.
    let mut place = vec![usize::MAX; func.blocks.len()];
    for (n, &block) in func.order.iter().enumerate() {
        place[block] = n;
    }
    let (mut blocks, mut succs) = (Vec::new(), Vec::new());
    for (n, &block) in func.order.iter().enumerate() {
        if n == 0 {
            let (pieces, _) = target.arguments(&func.params)?;
            for piece in &pieces {
                match piece.at {
                    Where::Reg(reg) => sel.push(copy(piece.class, Reg::P(reg), v(piece.v))),
                    Where::Stack(slot) => {
                        let at = super::HEADER + 8 * slot;
                        let (op, at) = if piece.class == SINGLE { (StackOp::LoadSingle, at + 4) } else { (StackOp::Load(piece.class), at) };
                        let kind = Kind::Stack(op, Place::Incoming(at));
                        sel.push(MI { kind, text: String::new(), regs: vec![(v(piece.v), Def)], clobbers: 0, toc: None });
                    }
                }
            }
        }
        let body = &func.blocks[block];
        for inst in &body.insts {
            sel.inst(inst)?;
        }
        sel.term(&body.term, &place, func.order.get(n + 1).copied())?;
        blocks.push(std::mem::take(&mut sel.out));
        // Where the block may go: its targets, and the next block where it has no end of its
        // own.
        let mut to: Vec<usize> = body.term.targets().iter().map(|&target| place[target]).collect();
        if body.term == Term::Unreachable && n + 1 < func.order.len() {
            to.push(n + 1);
        }
        succs.push(to);
    }
    drop_unread(&mut blocks);
    Ok(Selected { blocks, succs, classes: sel.classes, frame: sel.frame })
}

/// Takes out what makes only a register that nothing reads: numbers that went into the
/// instructions that read them, what was widened for a comparison of words, and the bits of
/// what the floating-point unit was asked about instead. An instruction that names no register
/// is an inline assembly's, and stays.
fn drop_unread(blocks: &mut [Vec<MI>]) {
    const MAKES: [&str; 19] = [
        "li", "lis", "ori", "oris", "addi", "clrldi", "rldicr", "rlwinm", "extsw", "extsh", "extsb", "sldi", "and", "add", "srdi", "sradi",
        "fabs", "fneg", "fmr",
    ];
    let only_makes = |mi: &MI| match &mi.kind {
        Kind::Copy(_) => matches!(mi.regs[1].0, Reg::V(_)),
        Kind::Stack(StackOp::Addr, _) => true,
        Kind::Plain if mi.regs.is_empty() => false,
        Kind::Plain if mi.text == BITS_SINGLE || mi.text == BITS_DOUBLE => true,
        Kind::Plain => mi.text.lines().all(|line| MAKES.contains(&line.split('\t').next().unwrap_or_default())),
        _ => false,
    };
    loop {
        let mut read: HashSet<V> = HashSet::new();
        for (reg, role) in blocks.iter().flatten().flat_map(|mi| &mi.regs) {
            if let (Reg::V(v), Use | UseDef) = (reg, role) {
                read.insert(*v);
            }
        }
        let unread = |mi: &MI| {
            let mut made = mi.regs.iter().filter(|(_, role)| !matches!(role, Use));
            mi.clobbers == 0 && only_makes(mi) && made.all(|(reg, role)| matches!((reg, role), (Reg::V(v), Def) if !read.contains(v)))
        };
        let before: usize = blocks.iter().map(Vec::len).sum();
        blocks.iter_mut().for_each(|block| block.retain(|mi| !unread(mi)));
        if blocks.iter().map(Vec::len).sum::<usize>() == before {
            return;
        }
    }
}
