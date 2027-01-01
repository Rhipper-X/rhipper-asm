//! Instruction selection: each operation of the legalized form as SuperH instructions over
//! virtual registers.
//!
//! `r0` is kept out of the allocator's hands: it holds a number or an offset for the length of
//! one group of instructions, and the address of a call. Most SuperH operations write their
//! second operand, so `d = a op b` is a move of `a` into `d` and then `op b,d`; the allocator
//! drops the move when it can give `d` the register of `a`.

use super::{CALLER_SAVED, DOUBLE, INT, Kind, Lit, MI, Place, SINGLE, StackOp, SuperH, Where};
use crate::Error;
use crate::lir::{AbiVal, B, Callee, Class, Cond, Conv, FOp, Func, Inst, Mem, Op, Rhs, Term, V};
use crate::regalloc::{Reg, Role};

use Role::{Def, Tmp, Use, UseDef};

pub(super) struct Selected {
    /// The instructions of each block, in the order of the layout.
    pub(super) blocks: Vec<Vec<MI>>,
    pub(super) succs: Vec<Vec<usize>>,
    pub(super) classes: Vec<u8>,
    /// The most bytes of stack the arguments of one call take.
    pub(super) outgoing: u32,
    /// Whether the function calls, and so must save `pr`.
    pub(super) calls: bool,
}

struct Sel {
    sh: SuperH,
    out: Vec<MI>,
    classes: Vec<u8>,
    outgoing: u32,
    calls: bool,
}

fn v(v: V) -> Reg {
    Reg::V(v)
}

fn plain(text: impl Into<String>, regs: &[(Reg, Role)]) -> MI {
    MI { kind: Kind::Plain, text: text.into(), regs: regs.to_vec(), clobbers: 0, lit: None }
}

fn fits8(value: i32) -> bool {
    (-128..=127).contains(&value)
}

/// The line that puts a number in `r0`, and the literal it reads when the number does not fit
/// an instruction.
fn imm_r0(value: u32) -> (String, Option<Lit>) {
    if fits8(value as i32) { (format!("mov\t#{},r0", value as i32), None) } else { ("mov.l\t{L},r0".to_owned(), Some(Lit::Word(value))) }
}

fn copy(class: u8, from: Reg, to: Reg) -> MI {
    let text = match class {
        INT => "mov\t{0},{1}",
        SINGLE => "fmov\t{0},{1}",
        _ => "fmov\t{0h},{1h}\nfmov\t{0l},{1l}",
    };
    MI { kind: Kind::Copy(class), text: text.to_owned(), regs: vec![(from, Use), (to, Def)], clobbers: 0, lit: None }
}

/// The fixed shifts that make a shift by `count`: sixteen, eight, two and one.
fn steps(mut count: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for step in [16, 8, 2, 1] {
        while count >= step {
            out.push(step);
            count -= step;
        }
    }
    out
}

fn step_name(left: bool, step: u32) -> String {
    let name = if left { "shll" } else { "shlr" };
    if step == 1 { name.to_owned() } else { format!("{name}{step}") }
}

impl Sel {
    fn class(&self, v: V) -> u8 {
        self.classes[v as usize]
    }

    fn fresh(&mut self) -> Reg {
        self.classes.push(INT);
        Reg::V(self.classes.len() as u32 - 1)
    }

    fn push(&mut self, mi: MI) {
        self.out.push(mi);
    }

    fn with_lit(&mut self, text: String, regs: &[(Reg, Role)], lit: Option<Lit>) {
        self.push(MI { kind: Kind::Plain, text, regs: regs.to_vec(), clobbers: 0, lit });
    }

    fn copy(&mut self, from: V, to: V) {
        self.push(copy(self.class(to), v(from), v(to)));
    }

    /// An operation on doubles, run with the unit in its double-precision mode: the bit `PR` of
    /// `fpscr` is set before and cleared after, through a register of the group's own. The
    /// instructions between must leave `r0` alone.
    fn precise(&mut self, body: &str, regs: &[(Reg, Role)], after: &str) {
        let scratch = self.fresh();
        let n = regs.len();
        let mut regs = regs.to_vec();
        regs.push((scratch, Tmp));
        let flip = format!("xor\tr0,{{{n}}}\nlds\t{{{n}}},fpscr");
        let text = format!("mov\t#8,r0\nshll16\tr0\nsts\tfpscr,{{{n}}}\n{flip}\n{body}\n{flip}{after}");
        self.push(plain(text, &regs));
    }

    /// `op r0,d` after the number is put in `r0`.
    fn through_r0(&mut self, value: u32, rest: &str, regs: &[(Reg, Role)]) {
        let (line, lit) = imm_r0(value);
        self.with_lit(format!("{line}\n{rest}"), regs, lit);
    }

    fn bin(&mut self, op: Op, d: V, a: V, b: Rhs) -> Result<(), Error> {
        let name = match op {
            Op::Add => "add",
            Op::Sub => "sub",
            Op::And => "and",
            Op::Or => "or",
            Op::Xor => "xor",
            Op::Mul | Op::Shl | Op::Lshr | Op::Ashr => "",
        };
        match (op, b) {
            (Op::Mul, Rhs::V(b)) => self.push(plain("mul.l\t{0},{1}\nsts\tmacl,{2}", &[(v(b), Use), (v(a), Use), (v(d), Def)])),
            (Op::Mul, Rhs::Imm(i)) => self.through_r0(i, "mul.l\tr0,{0}\nsts\tmacl,{1}", &[(v(a), Use), (v(d), Def)]),
            (Op::Shl | Op::Lshr | Op::Ashr, Rhs::V(b)) => {
                if self.sh != SuperH::Sh4 {
                    return Err(Error::at(0, "a shift by a register on a processor that has none"));
                }
                self.copy(a, d);
                let text = match op {
                    Op::Shl => "shld\t{0},{1}",
                    Op::Lshr => "neg\t{0},r0\nshld\tr0,{1}",
                    _ => "neg\t{0},r0\nshad\tr0,{1}",
                };
                self.push(plain(text, &[(v(b), Use), (v(d), UseDef)]));
            }
            (Op::Shl | Op::Lshr | Op::Ashr, Rhs::Imm(count)) => {
                self.copy(a, d);
                let count = count & 31;
                let dynamic = self.sh == SuperH::Sh4;
                let mut lines: Vec<String> = Vec::new();
                match op {
                    _ if count == 0 => {}
                    Op::Shl | Op::Lshr => {
                        let fixed = steps(count);
                        if dynamic && fixed.len() > 3 {
                            lines.push(format!("mov\t#{},r0", if op == Op::Shl { count as i32 } else { -(count as i32) }));
                            lines.push("shld\tr0,{0}".to_owned());
                        } else {
                            lines.extend(fixed.iter().map(|&step| format!("{}\t{{0}}", step_name(op == Op::Shl, step))));
                        }
                    }
                    _ if dynamic && count > 1 => {
                        lines.push(format!("mov\t#{},r0", -(count as i32)));
                        lines.push("shad\tr0,{0}".to_owned());
                    }
                    _ => {
                        // Without `shad`: the sign is brought down with the upper half or byte,
                        // and the rest is one place at a time.
                        let rest = match count {
                            24.. => {
                                lines.extend(["shlr16\t{0}", "shlr8\t{0}", "exts.b\t{0},{0}"].map(str::to_owned));
                                count - 24
                            }
                            16.. => {
                                lines.extend(["shlr16\t{0}", "exts.w\t{0},{0}"].map(str::to_owned));
                                count - 16
                            }
                            _ => count,
                        };
                        lines.extend((0..rest).map(|_| "shar\t{0}".to_owned()));
                    }
                }
                if !lines.is_empty() {
                    self.push(plain(lines.join("\n"), &[(v(d), UseDef)]));
                }
            }
            (_, Rhs::V(b)) => {
                self.copy(a, d);
                self.push(plain(format!("{name}\t{{0}},{{1}}"), &[(v(b), Use), (v(d), UseDef)]));
            }
            (Op::Add | Op::Sub, Rhs::Imm(i)) => {
                let i = if op == Op::Sub { i.wrapping_neg() } else { i };
                self.copy(a, d);
                if i == 0 {
                } else if fits8(i as i32) {
                    self.push(plain(format!("add\t#{},{{0}}", i as i32), &[(v(d), UseDef)]));
                } else {
                    self.through_r0(i, "add\tr0,{0}", &[(v(d), UseDef)]);
                }
            }
            (Op::And, Rhs::Imm(0xff)) => self.push(plain("extu.b\t{0},{1}", &[(v(a), Use), (v(d), Def)])),
            (Op::And, Rhs::Imm(0xffff)) => self.push(plain("extu.w\t{0},{1}", &[(v(a), Use), (v(d), Def)])),
            (Op::Xor, Rhs::Imm(u32::MAX)) => self.push(plain("not\t{0},{1}", &[(v(a), Use), (v(d), Def)])),
            (_, Rhs::Imm(i)) => {
                self.copy(a, d);
                self.through_r0(i, &format!("{name}\tr0,{{0}}"), &[(v(d), UseDef)]);
            }
        }
        Ok(())
    }

    /// The instructions that set `T` by a comparison, and the value of `T` that means the
    /// condition holds.
    fn compare(&mut self, cond: Cond, a: V, b: Rhs) -> bool {
        let zero = |text: &str| plain(text, &[(v(a), Use)]);
        if b == Rhs::Imm(0) {
            let (text, on) = match cond {
                // Against zero as unsigned numbers: above is not equal, and not above is equal.
                Cond::Eq | Cond::Ule => ("tst\t{0},{0}", true),
                Cond::Ne | Cond::Ugt => ("tst\t{0},{0}", false),
                Cond::Sge => ("cmp/pz\t{0}", true),
                Cond::Slt => ("cmp/pz\t{0}", false),
                Cond::Sgt => ("cmp/pl\t{0}", true),
                Cond::Sle => ("cmp/pl\t{0}", false),
                Cond::Uge => ("sett", true),
                Cond::Ult => ("clrt", true),
            };
            self.push(zero(text));
            return on;
        }
        // `cmp/xx m,n` sets `T` where `n xx m`.
        let (name, swap, on) = match cond {
            Cond::Eq => ("cmp/eq", false, true),
            Cond::Ne => ("cmp/eq", false, false),
            Cond::Sgt => ("cmp/gt", false, true),
            Cond::Slt => ("cmp/gt", true, true),
            Cond::Sge => ("cmp/ge", false, true),
            Cond::Sle => ("cmp/ge", true, true),
            Cond::Ugt => ("cmp/hi", false, true),
            Cond::Ult => ("cmp/hi", true, true),
            Cond::Uge => ("cmp/hs", false, true),
            Cond::Ule => ("cmp/hs", true, true),
        };
        match b {
            Rhs::V(b) => {
                let (m, n) = if swap { (a, b) } else { (b, a) };
                self.push(plain(format!("{name}\t{{0}},{{1}}"), &[(v(m), Use), (v(n), Use)]));
            }
            Rhs::Imm(i) => {
                let text = if swap { format!("{name}\t{{0}},r0") } else { format!("{name}\tr0,{{0}}") };
                self.through_r0(i, &text, &[(v(a), Use)]);
            }
        }
        on
    }

    /// The offset of a load or a store as the text of its address, with the line that puts the
    /// offset in `r0` when the instruction has no field for it.
    fn address(off: i32, mem: Mem) -> (Option<(String, Option<Lit>)>, String) {
        match mem {
            _ if off == 0 => (None, "@{0}".to_owned()),
            Mem::I32 if off % 4 == 0 && (0..=60).contains(&off) => (None, format!("@({off},{{0}})")),
            _ => (Some(imm_r0(off as u32)), "@(r0,{0})".to_owned()),
        }
    }

    fn memory(&mut self, load: bool, value: V, addr: V, off: i32, mem: Mem) {
        let name = match mem {
            Mem::I8 => "mov.b",
            Mem::I16 => "mov.w",
            Mem::I32 => "mov.l",
            Mem::I64 => unreachable!("a 64-bit word on a 32-bit machine"),
            Mem::F32 | Mem::F64 => "fmov",
        };
        let regs = [(v(addr), Use), (v(value), if load { Def } else { Use })];
        let line = |at: &str, part: &str| if load { format!("{name}\t{at},{{1{part}}}") } else { format!("{name}\t{{1{part}}},{at}") };
        if mem == Mem::F64 {
            // The word at the lower address is the low one where the bytes are little-endian.
            let (first, second) = if self.sh.big_endian() { ("h", "l") } else { ("l", "h") };
            let (set, lit) = imm_r0(off as u32);
            let text = format!("{set}\n{}\nadd\t#4,r0\n{}", line("@(r0,{0})", first), line("@(r0,{0})", second));
            self.with_lit(text, &regs, lit);
            return;
        }
        let (set, at) = Self::address(off, mem);
        match set {
            Some((set, lit)) => self.with_lit(format!("{set}\n{}", line(&at, "")), &regs, lit),
            None => self.push(plain(line(&at, ""), &regs)),
        }
    }

    fn call(&mut self, callee: &Callee, args: &[AbiVal], ret: Option<AbiVal>) {
        self.calls = true;
        let (pieces, stack) = self.sh.arguments(args);
        self.outgoing = self.outgoing.max(stack);
        let mut regs = Vec::new();
        for piece in &pieces {
            if let Where::Stack(at) = piece.at {
                let kind = Kind::Stack(StackOp::Store(piece.class), Place::Outgoing(at));
                self.push(MI { kind, text: String::new(), regs: vec![(v(piece.v), Use)], clobbers: 0, lit: None });
            }
        }
        for piece in &pieces {
            if let Where::Reg(reg) = piece.at {
                self.push(copy(piece.class, v(piece.v), Reg::P(reg)));
                regs.push((Reg::P(reg), Use));
            }
        }
        let results = ret.map(|ret| self.sh.result(ret)).unwrap_or_default();
        let (text, lit) = match callee {
            Callee::Symbol(name) => ("mov.l\t{L},r0\njsr\t@r0\n{S}".to_owned(), Some(Lit::Symbol(name.clone(), 0))),
            Callee::Register(target) => {
                regs.insert(0, (v(*target), Use));
                ("jsr\t@{0}\n{S}".to_owned(), None)
            }
        };
        for piece in &results {
            let Where::Reg(reg) = piece.at else { unreachable!("a result is in a register") };
            regs.push((Reg::P(reg), Def));
        }
        self.push(MI { kind: Kind::Plain, text, regs, clobbers: CALLER_SAVED, lit });
        for piece in &results {
            let Where::Reg(reg) = piece.at else { unreachable!() };
            self.push(copy(piece.class, Reg::P(reg), v(piece.v)));
        }
    }

    fn inst(&mut self, inst: &Inst) -> Result<(), Error> {
        match inst {
            Inst::Const(d, value) => {
                if fits8(*value as i32) {
                    self.push(plain(format!("mov\t#{},{{0}}", *value as i32), &[(v(*d), Def)]));
                } else {
                    self.with_lit("mov.l\t{L},{0}".to_owned(), &[(v(*d), Def)], Some(Lit::Word(*value)));
                }
            }
            Inst::FConst(d, bits) => match bits {
                0 => self.push(plain("fldi0\t{0}", &[(v(*d), Def)])),
                0x3f80_0000 => self.push(plain("fldi1\t{0}", &[(v(*d), Def)])),
                _ => self.through_r0(*bits, "lds\tr0,fpul\nfsts\tfpul,{0}", &[(v(*d), Def)]),
            },
            Inst::DConst(d, bits) => {
                self.through_r0((*bits >> 32) as u32, "lds\tr0,fpul\nfsts\tfpul,{0h}", &[(v(*d), Def)]);
                self.through_r0(*bits as u32, "lds\tr0,fpul\nfsts\tfpul,{0l}", &[(v(*d), UseDef)]);
            }
            Inst::Addr(d, symbol, addend) => {
                self.with_lit("mov.l\t{L},{0}".to_owned(), &[(v(*d), Def)], Some(Lit::Symbol(symbol.clone(), *addend)));
            }
            Inst::Frame(d, slot, off) => {
                let kind = Kind::Stack(StackOp::Addr, Place::Slot(*slot, *off));
                self.push(MI { kind, text: String::new(), regs: vec![(v(*d), Def)], clobbers: 0, lit: None });
            }
            Inst::Copy(d, s) => self.copy(*s, *d),
            Inst::Bin(op, d, a, b) => self.bin(*op, *d, *a, *b)?,
            Inst::AddWide { sub, lo, hi, alo, ahi, blo, bhi } => {
                self.copy(*alo, *lo);
                self.copy(*ahi, *hi);
                let name = if *sub { "subc" } else { "addc" };
                let text = format!("clrt\n{name}\t{{0}},{{1}}\n{name}\t{{2}},{{3}}");
                self.push(plain(text, &[(v(*blo), Use), (v(*lo), UseDef), (v(*bhi), Use), (v(*hi), UseDef)]));
            }
            Inst::MulWide { signed, lo, hi, a, b } => {
                let name = if *signed { "dmuls.l" } else { "dmulu.l" };
                let text = format!("{name}\t{{0}},{{1}}\nsts\tmacl,{{2}}\nsts\tmach,{{3}}");
                self.push(plain(text, &[(v(*b), Use), (v(*a), Use), (v(*lo), Def), (v(*hi), Def)]));
            }
            Inst::Ext { dst, src, bits, signed } => {
                let name = match (signed, bits) {
                    (false, 8) => "extu.b",
                    (false, _) => "extu.w",
                    (true, 8) => "exts.b",
                    (true, _) => "exts.w",
                };
                self.push(plain(format!("{name}\t{{0}},{{1}}"), &[(v(*src), Use), (v(*dst), Def)]));
            }
            Inst::Cmp(cond, d, a, b) => {
                let on = self.compare(*cond, *a, *b);
                let text = if on { "movt\t{0}" } else { "movt\tr0\nxor\t#1,r0\nmov\tr0,{0}" };
                self.push(plain(text, &[(v(*d), Def)]));
            }
            Inst::FCmp { gt, dst, a, b } => {
                let body = format!("{}\t{{0}},{{1}}", if *gt { "fcmp/gt" } else { "fcmp/eq" });
                let regs = [(v(*b), Use), (v(*a), Use), (v(*dst), Def)];
                if self.class(*a) == DOUBLE {
                    self.precise(&body, &regs, "\nmovt\t{2}");
                } else {
                    self.push(plain(format!("{body}\nmovt\t{{2}}"), &regs));
                }
            }
            Inst::Select { dst, cond, a, b } => {
                self.copy(*b, *dst);
                let take = match self.class(*dst) {
                    INT => "mov\t{1},{2}",
                    SINGLE => "fmov\t{1},{2}",
                    _ => "fmov\t{1h},{2h}\nfmov\t{1l},{2l}",
                };
                let text = format!("tst\t{{0}},{{0}}\nbt\t{{U}}\n{take}\n{{U}}:");
                self.push(plain(text, &[(v(*cond), Use), (v(*a), Use), (v(*dst), UseDef)]));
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
                self.copy(*a, *d);
                let (body, regs) = (format!("{name}\t{{0}},{{1}}"), [(v(*b), Use), (v(*d), UseDef)]);
                if self.class(*d) == DOUBLE {
                    self.precise(&body, &regs, "");
                } else {
                    self.push(plain(body, &regs));
                }
            }
            Inst::FNeg(d, s) | Inst::FAbs(d, s) => {
                // The sign is the top bit of a single and of the high word of a double, and
                // these two instructions change nothing else.
                self.copy(*s, *d);
                let name = if matches!(inst, Inst::FNeg(..)) { "fneg" } else { "fabs" };
                let part = if self.class(*d) == DOUBLE { "h" } else { "" };
                self.push(plain(format!("{name}\t{{0{part}}}"), &[(v(*d), UseDef)]));
            }
            Inst::Conv(conv, d, s) => {
                let regs = [(v(*s), Use), (v(*d), Def)];
                let double = self.class(*d) == DOUBLE || self.class(*s) == DOUBLE;
                let (body, after) = match conv {
                    Conv::FromInt => ("lds\t{0},fpul\nfloat\tfpul,{1}", ""),
                    Conv::ToInt => ("ftrc\t{0},fpul", "\nsts\tfpul,{1}"),
                    Conv::Widen => ("flds\t{0},fpul\nfcnvsd\tfpul,{1}", ""),
                    Conv::Narrow => ("fcnvds\t{0},fpul", "\nfsts\tfpul,{1}"),
                    Conv::Bits => ("flds\t{0},fpul\nsts\tfpul,{1}", ""),
                    Conv::FromBits => ("lds\t{0},fpul\nfsts\tfpul,{1}", ""),
                };
                if double {
                    self.precise(body, &regs, after);
                } else {
                    self.push(plain(format!("{body}{after}"), &regs));
                }
            }
            Inst::DBits { lo, hi, src } => {
                let text = "flds\t{0h},fpul\nsts\tfpul,{1}\nflds\t{0l},fpul\nsts\tfpul,{2}";
                self.push(plain(text, &[(v(*src), Use), (v(*hi), Def), (v(*lo), Def)]));
            }
            Inst::BitsD { dst, lo, hi } => {
                let text = "lds\t{0},fpul\nfsts\tfpul,{2h}\nlds\t{1},fpul\nfsts\tfpul,{2l}";
                self.push(plain(text, &[(v(*hi), Use), (v(*lo), Use), (v(*dst), Def)]));
            }
            Inst::Call { callee, args, ret, .. } => self.call(callee, args, *ret),
            // What the legalizer makes only for a processor that says it has them.
            Inst::Const64(..)
            | Inst::Div { .. }
            | Inst::Clz { .. }
            | Inst::Fma { .. }
            | Inst::EntrySp(_)
            | Inst::Trap
            | Inst::Asm { .. } => {
                return Err(Error::at(0, "an operation SuperH has no selection for"));
            }
        }
        Ok(())
    }

    fn jump(&mut self, to: usize) {
        self.push(MI { kind: Kind::Jump(to), text: String::new(), regs: Vec::new(), clobbers: 0, lit: None });
    }

    /// The end of a block; `next` is the block laid out after it.
    fn term(&mut self, term: &Term, place: &[usize], next: Option<B>) {
        match term {
            Term::Jump(to) => {
                if Some(*to) != next {
                    self.jump(place[*to]);
                }
            }
            Term::Br(cond, a, b, then, otherwise) => {
                let on = self.compare(*cond, *a, *b);
                let branch = |on: bool, to: B| MI {
                    kind: Kind::CondJump { on, to: place[to] },
                    text: String::new(),
                    regs: Vec::new(),
                    clobbers: 0,
                    lit: None,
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
                let pieces = value.map(|value| self.sh.result(value)).unwrap_or_default();
                let mut regs = Vec::new();
                // The second register first: the load of a spilled value may pass through `r0`.
                for piece in pieces.iter().rev() {
                    let Where::Reg(reg) = piece.at else { unreachable!() };
                    self.push(copy(piece.class, v(piece.v), Reg::P(reg)));
                    regs.push((Reg::P(reg), Use));
                }
                self.push(MI { kind: Kind::Ret, text: String::new(), regs, clobbers: 0, lit: None });
            }
            Term::Unreachable => {}
        }
    }
}

pub(super) fn select(sh: SuperH, func: &Func) -> Result<Selected, Error> {
    let classes = func
        .classes
        .iter()
        .map(|class| match class {
            Class::I => INT,
            Class::F => SINGLE,
            Class::D => DOUBLE,
        })
        .collect();
    let mut sel = Sel { sh, out: Vec::new(), classes, outgoing: 0, calls: false };
    // The place of each block in the layout.
    let mut place = vec![usize::MAX; func.blocks.len()];
    for (n, &block) in func.order.iter().enumerate() {
        place[block] = n;
    }
    let (mut blocks, mut succs) = (Vec::new(), Vec::new());
    for (n, &block) in func.order.iter().enumerate() {
        if n == 0 {
            let (pieces, _) = sh.arguments(&func.params);
            for piece in &pieces {
                match piece.at {
                    Where::Reg(reg) => sel.push(copy(piece.class, Reg::P(reg), v(piece.v))),
                    Where::Stack(at) => {
                        let kind = Kind::Stack(StackOp::Load(piece.class), Place::Incoming(at));
                        sel.push(MI { kind, text: String::new(), regs: vec![(v(piece.v), Def)], clobbers: 0, lit: None });
                    }
                }
            }
        }
        let body = &func.blocks[block];
        for inst in &body.insts {
            sel.inst(inst)?;
        }
        sel.term(&body.term, &place, func.order.get(n + 1).copied());
        blocks.push(std::mem::take(&mut sel.out));
        // Where the block may go: its targets, and the next block where it has no end of its
        // own.
        let mut to: Vec<usize> = body.term.targets().iter().map(|&target| place[target]).collect();
        if body.term == Term::Unreachable && n + 1 < func.order.len() {
            to.push(n + 1);
        }
        succs.push(to);
    }
    Ok(Selected { blocks, succs, classes: sel.classes, outgoing: sel.outgoing, calls: sel.calls })
}
