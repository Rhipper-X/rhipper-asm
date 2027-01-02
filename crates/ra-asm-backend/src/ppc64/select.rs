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
    /// The registers that only ever hold how two others that are written once compare.
    compared: HashMap<V, (Cond, V, Rhs)>,
    /// Those of them that only choices read, which compare for themselves: they are not made.
    fused: HashSet<V>,
}

/// The one instruction that leaves of a register the bits a mask has, if there is one.
fn masked(mask: u64) -> Option<String> {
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
        if op == Op::And
            && let Some(text) = number.and_then(masked)
        {
            self.push(plain(text, &[(v(d), Def), (v(a), Use)]));
            return;
        }
        let b = match number {
            Some(number) if (-0x8000..0x8000).contains(&(number as i64)) => Rhs::Imm(number as u32),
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
        if !self.compare_words(signed, unsigned, a, b) {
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

    /// Compares the low words of what two registers were widened from, where both were alike
    /// and as the condition needs them.
    fn compare_words(&mut self, signed: bool, unsigned: bool, a: V, b: Rhs) -> bool {
        let Some(&(a, sign)) = self.widened.get(&a) else { return false };
        if signed && !sign || unsigned && sign {
            return false;
        }
        let number = match b {
            Rhs::Imm(b) => Some(i64::from(b as i32)),
            Rhs::V(b) => self.numbers.get(&b).map(|&number| number as i64),
        };
        match (number, b) {
            (Some(number), _) if sign && fits16(number) => self.push(plain(format!("cmpwi\t{{0}},{number}"), &[(v(a), Use)])),
            (Some(number), _) if !sign && (0..0x1_0000).contains(&number) => {
                self.push(plain(format!("cmplwi\t{{0}},{number}"), &[(v(a), Use)]));
            }
            (None, Rhs::V(b))
                if let Some(&(b, other)) = self.widened.get(&b)
                    && sign == other =>
            {
                let name = if sign { "cmpw" } else { "cmplw" };
                self.push(plain(format!("{name}\t{{0}},{{1}}"), &[(v(a), Use), (v(b), Use)]));
            }
            _ => return false,
        }
        true
    }

    fn compare_whole(&mut self, signed: bool, unsigned: bool, a: V, b: Rhs) {
        let name = if unsigned { "cmpld" } else { "cmpd" };
        match b {
            Rhs::V(b) => self.push(plain(format!("{name}\t{{0}},{{1}}"), &[(v(a), Use), (v(b), Use)])),
            Rhs::Imm(b) => {
                let b = i64::from(b as i32);
                let regs = [(v(a), Use)];
                if !unsigned && fits16(b) {
                    self.push(plain(format!("cmpdi\t{{0}},{b}"), &regs));
                } else if !signed && (0..0x1_0000).contains(&b) {
                    self.push(plain(format!("cmpldi\t{{0}},{b}"), &regs));
                } else {
                    self.through_r0(b, &format!("{name}\t{{0}},0"), &regs);
                }
            }
        }
    }

    fn memory(&mut self, load: bool, value: V, addr: V, off: i32, mem: Mem) {
        // The doubleword forms have no room for the low two bits of a displacement.
        let (name, fours) = match (mem, load) {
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
            Inst::Copy(d, s) => self.copy(*s, *d),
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
            Inst::Ext { dst, src, bits, signed } => {
                let text = match (signed, bits) {
                    (false, bits) => format!("clrldi\t{{0}},{{1}},{}", 64 - u32::from(*bits)),
                    (true, 8) => "extsb\t{0},{1}".to_owned(),
                    (true, 16) => "extsh\t{0},{1}".to_owned(),
                    (true, _) => "extsw\t{0},{1}".to_owned(),
                };
                self.push(plain(text, &[(v(*dst), Def), (v(*src), Use)]));
            }
            Inst::Cmp(_, d, ..) if self.fused.contains(d) => {}
            Inst::Cmp(cond, d, a, b) => {
                let (test, on) = self.compare(*cond, *a, *b);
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
                self.copy(*b, *dst);
                let take = if self.class(*dst) == INT { "mr" } else { "fmr" };
                if let Some(&(held, x, y)) = self.compared.get(cond) {
                    let (test, on) = self.compare(held, x, y);
                    let text = format!("{}\t{{U}}\n{take}\t{{1}},{{0}}\n{{U}}:", test.branch(!on));
                    self.push(plain(text, &[(v(*a), Use), (v(*dst), UseDef)]));
                } else {
                    let text = format!("cmpdi\t{{0}},0\nbeq\t{{U}}\n{take}\t{{2}},{{1}}\n{{U}}:");
                    self.push(plain(text, &[(v(*cond), Use), (v(*a), Use), (v(*dst), UseDef)]));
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
                    Conv::Bits if double => self.through("stfd\t{1},{T}(1)\nld\t{0},{T}(1)", &regs),
                    Conv::Bits => self.through("stfs\t{1},{T}(1)\nlwz\t{0},{T}(1)", &regs),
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

    fn jump(&mut self, to: usize) {
        self.push(MI { kind: Kind::Jump(to), text: String::new(), regs: Vec::new(), clobbers: 0, toc: None });
    }

    /// The end of a block; `next` is the block laid out after it.
    fn term(&mut self, term: &Term, place: &[usize], next: Option<B>) -> Result<(), Error> {
        match term {
            Term::Jump(to) => {
                if Some(*to) != next {
                    self.jump(place[*to]);
                }
            }
            Term::Br(cond, a, b, then, otherwise) => {
                let (test, on) = self.compare(*cond, *a, *b);
                let branch = |on: bool, to: B| MI {
                    kind: Kind::CondJump { test, on, to: place[to] },
                    text: String::new(),
                    regs: Vec::new(),
                    clobbers: 0,
                    toc: None,
                };
                if Some(*then) == next {
                    self.push(branch(!on, *otherwise));
                } else {
                    self.push(branch(on, *then));
                    if Some(*otherwise) != next {
                        self.jump(place[*otherwise]);
                    }
                }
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
        }
    }
}

pub(super) fn select(target: PowerPc64, func: &Func) -> Result<Selected, Error> {
    let classes = func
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
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        match *inst {
            Inst::Const(d, number) if once(d) => numbers.insert(d, u64::from(number)),
            Inst::Const64(d, number) if once(d) => numbers.insert(d, number),
            _ => None,
        };
    }
    let mut params = HashSet::new();
    for param in &func.params {
        param.each(&mut |v| {
            params.insert(v);
        });
    }
    // A parameter is written once too, if no instruction writes it.
    let steady = |v: V| if params.contains(&v) { !writes.contains_key(&v) } else { once(v) };
    let mut widened = HashMap::new();
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        let (d, s, signed) = match *inst {
            Inst::Ext { dst, src, bits: 32, signed } => (dst, src, signed),
            Inst::Bin(Op::And, d, s, Rhs::V(mask)) if numbers.get(&mask) == Some(&0xffff_ffff) => (d, s, false),
            _ => continue,
        };
        if once(d) && steady(s) {
            widened.insert(d, (s, signed));
        }
    }
    let (mut sums, mut compared) = (HashMap::new(), HashMap::new());
    let (mut reads, mut chosen): (HashMap<V, u32>, HashMap<V, u32>) = (HashMap::new(), HashMap::new());
    for block in &func.blocks {
        for inst in &block.insts {
            inst.regs(&mut |v| *reads.entry(v).or_default() += 1, &mut |_| {});
            match *inst {
                Inst::Bin(Op::Add, d, a, Rhs::V(b)) if once(d) && steady(a) && steady(b) => {
                    if !numbers.contains_key(&a) && !numbers.contains_key(&b) {
                        sums.insert(d, (a, b));
                    }
                }
                Inst::Cmp(cond, d, a, b) if once(d) && steady(a) => {
                    if match b {
                        Rhs::V(b) => steady(b),
                        Rhs::Imm(_) => true,
                    } {
                        compared.insert(d, (cond, a, b));
                    }
                }
                Inst::Select { cond, a, b, .. } if a != cond && b != cond => *chosen.entry(cond).or_default() += 1,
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
    let fused: HashSet<V> = compared.keys().copied().filter(|d| chosen.contains_key(d) && reads.get(d) == chosen.get(d)).collect();
    let frame = Frame::default();
    let mut sel = Sel {
        target,
        name: &func.name,
        out: Vec::new(),
        classes,
        frame,
        assemblies: 0,
        places,
        made,
        numbers,
        widened,
        sums,
        compared,
        fused,
    };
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
/// instructions that read them, and what was widened for a comparison of words.
fn drop_unread(blocks: &mut [Vec<MI>]) {
    const MAKES: [&str; 14] =
        ["li", "lis", "ori", "oris", "addi", "clrldi", "rldicr", "rlwinm", "extsw", "extsh", "extsb", "sldi", "and", "add"];
    let only_makes = |mi: &MI| match &mi.kind {
        Kind::Copy(_) => matches!(mi.regs[1].0, Reg::V(_)),
        Kind::Stack(StackOp::Addr, _) => true,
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
