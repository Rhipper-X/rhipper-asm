//! The legalized form a target selects from: operations a machine of one word size has, over
//! virtual registers of three classes, with nothing of any one processor in it.
//!
//! The word is the processor's ([`crate::Caps::word`]): 32 bits or 64. An integer register
//! holds a word, and every operation is on whole words. A value of two words is two registers;
//! a value narrower than a word is in a register whose upper bits are not defined, and is
//! widened where an operation reads them. A phi is gone: the moves it stands for are at the
//! ends of the blocks before it.
//!
//! On a 64-bit machine an [`Rhs::Imm`] is its 32 bits with their sign carried up, a number is
//! an [`Inst::Const64`] and never an [`Inst::Const`], the shifts count below 64, and the
//! conversions between integers and floating point are of 64-bit integers.

use std::collections::{HashMap, HashSet};

/// A virtual register.
pub type V = u32;
/// A block, by its place in [`Func::blocks`].
pub type B = usize;

/// What a virtual register holds: a word of integer, a single or a double.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    I,
    F,
    D,
}

/// The second operand of an operation: a register, or a number the target puts where it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rhs {
    V(V),
    Imm(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    And,
    Or,
    Xor,
    /// The shifts: the count is below 32.
    Shl,
    Lshr,
    Ashr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    Eq,
    Ne,
    Slt,
    Sle,
    Sgt,
    Sge,
    Ult,
    Ule,
    Ugt,
    Uge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// What a load or a store moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mem {
    I8,
    I16,
    I32,
    /// On a 64-bit machine only.
    I64,
    F32,
    F64,
}

/// Where an operand of an inline assembly is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsmPlace {
    /// The register the constraint names.
    Fixed(String),
    /// Any register of the class of the operand's value.
    Any,
    /// A number written into the text.
    Number(i64),
    /// Where the operand of this number is: an input the text reads in the place it writes.
    Tied(usize),
}

/// An operand of an inline assembly, in the order the text numbers them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsmOperand {
    pub place: AsmPlace,
    /// The register whose value the place has before the text runs, and the one that takes
    /// what the place has after it.
    pub read: Option<V>,
    pub written: Option<V>,
    /// The text writes the place before it has read all it reads.
    pub early: bool,
}

/// The conversions a floating-point unit does; the classes of the two registers say between what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conv {
    /// A signed 32-bit integer to a single or a double.
    FromInt,
    /// A single or a double to a signed 32-bit integer, toward zero.
    ToInt,
    /// A single to a double.
    Widen,
    /// A double to a single.
    Narrow,
    /// The bits of a single as an integer, and back.
    Bits,
    FromBits,
}

/// A value as the calling convention sees it: an argument, a parameter or a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiVal {
    I32(V),
    I64 {
        lo: V,
        hi: V,
    },
    F32(V),
    F64(V),
    /// The address the callee writes its result to.
    Sret(V),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callee {
    Symbol(String),
    Register(V),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inst {
    Const(V, u32),
    /// A number of a 64-bit machine.
    Const64(V, u64),
    /// The bits of a single, and of a double.
    FConst(V, u32),
    DConst(V, u64),
    /// The address of a symbol with a number added.
    Addr(V, String, i32),
    /// The address of a slot of the frame with a number added.
    Frame(V, u32, i32),
    Copy(V, V),
    Bin(Op, V, V, Rhs),
    /// `lo:hi = alo:ahi + blo:bhi`, or the difference.
    AddWide {
        sub: bool,
        lo: V,
        hi: V,
        alo: V,
        ahi: V,
        blo: V,
        bhi: V,
    },
    /// The product of two registers, of two words.
    MulWide {
        signed: bool,
        lo: V,
        hi: V,
        a: V,
        b: V,
    },
    /// The quotient of two registers, on a processor that divides. Where the divisor is zero,
    /// or the quotient does not fit, the result is whatever the processor leaves.
    Div {
        signed: bool,
        dst: V,
        a: V,
        b: V,
    },
    /// How many of the low `bits` bits of a register, 32 or 64, are zero above its highest one:
    /// `bits` where all are.
    Clz {
        dst: V,
        src: V,
        bits: u8,
    },
    /// `a * b + c`, rounded once.
    Fma {
        dst: V,
        a: V,
        b: V,
        c: V,
    },
    /// The stack pointer the function was entered with.
    EntrySp(V),
    /// The instruction that stops the program.
    Trap,
    /// The text of an inline assembly, in the source's own syntax for its operands, and the
    /// registers the constraints say it destroys.
    Asm {
        text: String,
        operands: Vec<AsmOperand>,
        clobbers: Vec<String>,
    },
    /// The low 8 or 16 bits widened to a word; on a 64-bit machine the low 32 as well.
    Ext {
        dst: V,
        src: V,
        bits: u8,
        signed: bool,
    },
    /// One where the condition holds, zero where it does not.
    Cmp(Cond, V, V, Rhs),
    /// One where `a == b`, or `a > b`, and neither is a NaN; zero otherwise.
    FCmp {
        gt: bool,
        dst: V,
        a: V,
        b: V,
    },
    /// `a` where `cond` is not zero, else `b`.
    Select {
        dst: V,
        cond: V,
        a: V,
        b: V,
    },
    Load {
        dst: V,
        addr: V,
        off: i32,
        mem: Mem,
    },
    Store {
        src: V,
        addr: V,
        off: i32,
        mem: Mem,
    },
    FBin(FOp, V, V, V),
    FNeg(V, V),
    FAbs(V, V),
    Conv(Conv, V, V),
    /// The halves of a double as integers, and a double of two halves.
    DBits {
        lo: V,
        hi: V,
        src: V,
    },
    BitsD {
        dst: V,
        lo: V,
        hi: V,
    },
    Call {
        callee: Callee,
        args: Vec<AbiVal>,
        ret: Option<AbiVal>,
        /// The function called takes a variable number of arguments.
        variadic: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Jump(B),
    /// To the first block where the condition holds, else to the second.
    Br(Cond, V, Rhs, B, B),
    Ret(Option<AbiVal>),
    Unreachable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub insts: Vec<Inst>,
    pub term: Term,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Func {
    pub name: String,
    pub global: bool,
    pub params: Vec<AbiVal>,
    pub blocks: Vec<Block>,
    /// The order the blocks are laid out in; the first is the entry.
    pub order: Vec<B>,
    /// The class of each virtual register.
    pub classes: Vec<Class>,
    /// The slots of the frame: the size and the alignment of each, in bytes.
    pub slots: Vec<(u32, u32)>,
    /// Whether a load or a store of the source was `volatile`: every load of the function is
    /// then made, however lately its place was read or written.
    pub volatile: bool,
}

impl Func {
    pub fn fresh(&mut self, class: Class) -> V {
        self.classes.push(class);
        self.classes.len() as V - 1
    }
}

impl AbiVal {
    pub fn each(self, f: &mut impl FnMut(V)) {
        match self {
            AbiVal::I32(v) | AbiVal::F32(v) | AbiVal::F64(v) | AbiVal::Sret(v) => f(v),
            AbiVal::I64 { lo, hi } => {
                f(lo);
                f(hi);
            }
        }
    }
}

impl Inst {
    /// The registers the instruction reads and the ones it writes.
    pub fn regs(&self, used: &mut impl FnMut(V), defined: &mut impl FnMut(V)) {
        let rhs = |rhs: &Rhs, used: &mut dyn FnMut(V)| {
            if let Rhs::V(v) = rhs {
                used(*v);
            }
        };
        match self {
            Inst::Const(d, _)
            | Inst::Const64(d, _)
            | Inst::FConst(d, _)
            | Inst::DConst(d, _)
            | Inst::Addr(d, ..)
            | Inst::Frame(d, ..)
            | Inst::EntrySp(d) => defined(*d),
            Inst::Trap => {}
            Inst::Asm { operands, .. } => {
                for operand in operands {
                    operand.read.into_iter().for_each(&mut *used);
                    operand.written.into_iter().for_each(&mut *defined);
                }
            }
            Inst::Div { dst, a, b, .. } => {
                used(*a);
                used(*b);
                defined(*dst);
            }
            Inst::Fma { dst, a, b, c } => {
                used(*a);
                used(*b);
                used(*c);
                defined(*dst);
            }
            Inst::Copy(d, s) | Inst::FNeg(d, s) | Inst::FAbs(d, s) | Inst::Conv(_, d, s) | Inst::Clz { dst: d, src: s, .. } => {
                used(*s);
                defined(*d);
            }
            Inst::Bin(_, d, a, b) | Inst::Cmp(_, d, a, b) => {
                used(*a);
                rhs(b, used);
                defined(*d);
            }
            Inst::AddWide { lo, hi, alo, ahi, blo, bhi, .. } => {
                for v in [alo, ahi, blo, bhi] {
                    used(*v);
                }
                defined(*lo);
                defined(*hi);
            }
            Inst::MulWide { lo, hi, a, b, .. } => {
                used(*a);
                used(*b);
                defined(*lo);
                defined(*hi);
            }
            Inst::Ext { dst, src, .. } => {
                used(*src);
                defined(*dst);
            }
            Inst::FCmp { dst, a, b, .. } | Inst::FBin(_, dst, a, b) => {
                used(*a);
                used(*b);
                defined(*dst);
            }
            Inst::Select { dst, cond, a, b } => {
                used(*cond);
                used(*a);
                used(*b);
                defined(*dst);
            }
            Inst::Load { dst, addr, .. } => {
                used(*addr);
                defined(*dst);
            }
            Inst::Store { src, addr, .. } => {
                used(*src);
                used(*addr);
            }
            Inst::DBits { lo, hi, src } => {
                used(*src);
                defined(*lo);
                defined(*hi);
            }
            Inst::BitsD { dst, lo, hi } => {
                used(*lo);
                used(*hi);
                defined(*dst);
            }
            Inst::Call { callee, args, ret, .. } => {
                if let Callee::Register(v) = callee {
                    used(*v);
                }
                for arg in args {
                    arg.each(used);
                }
                if let Some(ret) = ret {
                    ret.each(defined);
                }
            }
        }
    }

    fn has_effect(&self) -> bool {
        matches!(self, Inst::Store { .. } | Inst::Load { .. } | Inst::Call { .. } | Inst::Trap | Inst::Asm { .. })
    }
}

impl Inst {
    /// Every register the instruction names, read or written.
    pub(crate) fn each_mut(&mut self, f: &mut impl FnMut(&mut V)) {
        let abi = |value: &mut AbiVal, f: &mut dyn FnMut(&mut V)| match value {
            AbiVal::I32(v) | AbiVal::F32(v) | AbiVal::F64(v) | AbiVal::Sret(v) => f(v),
            AbiVal::I64 { lo, hi } => {
                f(lo);
                f(hi);
            }
        };
        match self {
            Inst::Const(d, _)
            | Inst::Const64(d, _)
            | Inst::FConst(d, _)
            | Inst::DConst(d, _)
            | Inst::Addr(d, ..)
            | Inst::Frame(d, ..)
            | Inst::EntrySp(d) => f(d),
            Inst::Trap => {}
            Inst::Asm { operands, .. } => {
                for operand in operands {
                    operand.read.iter_mut().for_each(&mut *f);
                    operand.written.iter_mut().for_each(&mut *f);
                }
            }
            Inst::Div { dst, a, b, .. } => [dst, a, b].into_iter().for_each(f),
            Inst::Fma { dst, a, b, c } => [dst, a, b, c].into_iter().for_each(f),
            Inst::Copy(d, s) | Inst::FNeg(d, s) | Inst::FAbs(d, s) | Inst::Conv(_, d, s) | Inst::Clz { dst: d, src: s, .. } => {
                f(d);
                f(s);
            }
            Inst::Bin(_, d, a, b) | Inst::Cmp(_, d, a, b) => {
                f(d);
                f(a);
                if let Rhs::V(b) = b {
                    f(b);
                }
            }
            Inst::AddWide { lo, hi, alo, ahi, blo, bhi, .. } => [lo, hi, alo, ahi, blo, bhi].into_iter().for_each(f),
            Inst::MulWide { lo, hi, a, b, .. } => [lo, hi, a, b].into_iter().for_each(f),
            Inst::Ext { dst, src, .. } => [dst, src].into_iter().for_each(f),
            Inst::FCmp { dst, a, b, .. } | Inst::FBin(_, dst, a, b) => [dst, a, b].into_iter().for_each(f),
            Inst::Select { dst, cond, a, b } => [dst, cond, a, b].into_iter().for_each(f),
            Inst::Load { dst, addr, .. } => [dst, addr].into_iter().for_each(f),
            Inst::Store { src, addr, .. } => [src, addr].into_iter().for_each(f),
            Inst::DBits { lo, hi, src } => [lo, hi, src].into_iter().for_each(f),
            Inst::BitsD { dst, lo, hi } => [dst, lo, hi].into_iter().for_each(f),
            Inst::Call { callee, args, ret, .. } => {
                if let Callee::Register(v) = callee {
                    f(v);
                }
                for arg in args {
                    abi(arg, f);
                }
                if let Some(ret) = ret {
                    abi(ret, f);
                }
            }
        }
    }
}

/// Joins a value made for one move with the register it is moved to: where a register is
/// written once and read once, by a move into a register written nowhere else, the instruction
/// that made it writes the move's target and the move is gone.
pub fn join_moves(func: &mut Func) {
    loop {
        let count = func.classes.len();
        let (mut defs, mut uses) = (vec![0u32; count], vec![0u32; count]);
        for param in &func.params {
            // A parameter is written by the caller too: it is never joined.
            param.each(&mut |v| defs[v as usize] += 2);
        }
        for block in &func.blocks {
            for inst in &block.insts {
                inst.regs(&mut |v| uses[v as usize] += 1, &mut |v| defs[v as usize] += 1);
            }
            match &block.term {
                Term::Br(_, a, b, ..) => {
                    uses[*a as usize] += 1;
                    if let Rhs::V(b) = b {
                        uses[*b as usize] += 1;
                    }
                }
                Term::Ret(Some(value)) => value.each(&mut |v| uses[v as usize] += 1),
                _ => {}
            }
        }
        // Each register to the one that takes its place. One pass joins no chain of two moves:
        // the next pass does.
        let mut renamed: Vec<Option<V>> = vec![None; count];
        let mut taken = vec![false; count];
        for block in &mut func.blocks {
            block.insts.retain(|inst| {
                let Inst::Copy(d, s) = *inst else { return true };
                let (d, s) = (d as usize, s as usize);
                let joins = d != s
                    && defs[d] == 1
                    && defs[s] == 1
                    && uses[s] == 1
                    && func.classes[d] == func.classes[s]
                    && !taken[d]
                    && !taken[s]
                    && renamed[d].is_none();
                if joins {
                    renamed[s] = Some(d as V);
                    taken[d] = true;
                    taken[s] = true;
                }
                !joins
            });
        }
        if renamed.iter().all(Option::is_none) {
            return;
        }
        for block in &mut func.blocks {
            for inst in &mut block.insts {
                inst.each_mut(&mut |v| {
                    if let Some(to) = renamed[*v as usize] {
                        *v = to;
                    }
                });
            }
        }
    }
}

/// How many instructions write each register; a parameter is written where the function starts.
pub fn writes(func: &Func) -> Vec<u32> {
    let mut writes = vec![0u32; func.classes.len()];
    for param in &func.params {
        param.each(&mut |v| writes[v as usize] += 1);
    }
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        inst.regs(&mut |_| {}, &mut |v| writes[v as usize] += 1);
    }
    writes
}

/// Has what reads a copy read what it was made from: anywhere, where that is written once as the
/// copy is, and else as far as the block goes before it is written again.
pub fn forward_copies(func: &mut Func) {
    let writes = writes(func);
    let once = |v: V| writes[v as usize] == 1;
    let mut from: HashMap<V, V> = HashMap::new();
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        if let Inst::Copy(d, s) = *inst
            && once(d)
            && once(s)
            && func.classes[d as usize] == func.classes[s as usize]
        {
            from.insert(d, s);
        }
    }
    let first = |mut v: V| {
        // No ring, but in code no path reaches.
        for _ in 0..1000 {
            let Some(&s) = from.get(&v) else { break };
            v = s;
        }
        v
    };
    for block in &mut func.blocks {
        let mut here: HashMap<V, V> = HashMap::new();
        for inst in &mut block.insts {
            let mut written = Vec::new();
            inst.regs(&mut |_| {}, &mut |v| written.push(v));
            inst.each_mut(&mut |v| {
                if !written.contains(v) {
                    *v = first(*v);
                    *v = here.get(v).copied().unwrap_or(*v);
                }
            });
            here.retain(|_, s| !written.contains(s));
            if let Inst::Copy(d, s) = *inst
                && once(d)
                && d != s
                && func.classes[d as usize] == func.classes[s as usize]
            {
                here.insert(d, s);
            }
        }
        let read = |v: &mut V| {
            *v = first(*v);
            *v = here.get(v).copied().unwrap_or(*v);
        };
        if let Term::Br(_, a, b, ..) = &mut block.term {
            read(a);
            if let Rhs::V(b) = b {
                read(b);
            }
        }
    }
}

/// What a register is the sum of: another register or the address of a slot, and a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    Reg(V),
    Slot(u32),
}

/// Gives each load and store the register its address was first made from, with the numbers that
/// were added since as its displacement, where `reaches` says that an access of that kind has
/// room for it; and makes the address of a place in a slot in one step. Only of registers that
/// are written once, whose value is the same wherever it is read.
pub fn fold_addresses(func: &mut Func, reaches: impl Fn(i64, Mem) -> bool) {
    let writes = writes(func);
    let once = |v: V| writes[v as usize] == 1;
    let mut made: HashMap<V, (Base, i64)> = HashMap::new();
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        let (d, from) = match *inst {
            Inst::Frame(d, slot, off) => (d, (Base::Slot(slot), i64::from(off))),
            Inst::Copy(d, s) if once(s) => (d, (Base::Reg(s), 0)),
            Inst::Bin(Op::Add, d, a, Rhs::Imm(n)) if once(a) => (d, (Base::Reg(a), i64::from(n as i32))),
            Inst::Bin(Op::Sub, d, a, Rhs::Imm(n)) if once(a) => (d, (Base::Reg(a), -i64::from(n as i32))),
            _ => continue,
        };
        if once(d) {
            made.insert(d, from);
        }
    }
    // From a register to the first of the sums it is the last of.
    let root = |v: V| {
        let (mut base, mut off) = (Base::Reg(v), 0i64);
        // Each is written once, by what was there before it: no ring, but for code that no
        // path reaches.
        for _ in 0..1000 {
            let Base::Reg(reg) = base else { break };
            let Some(&(next, step)) = made.get(&reg) else { break };
            (base, off) = (next, off.saturating_add(step));
        }
        (base, off)
    };
    let mut classes = std::mem::take(&mut func.classes);
    for block in &mut func.blocks {
        let mut out = Vec::with_capacity(block.insts.len());
        for mut inst in std::mem::take(&mut block.insts) {
            match &mut inst {
                Inst::Load { addr, off, mem, .. } | Inst::Store { addr, off, mem, .. } => {
                    let (base, more) = root(*addr);
                    let total = more.saturating_add(i64::from(*off));
                    if let Ok(whole) = i32::try_from(total)
                        && reaches(total, *mem)
                    {
                        match base {
                            Base::Reg(reg) => (*addr, *off) = (reg, whole),
                            Base::Slot(slot) => {
                                // A register for this place alone, which the target need not make.
                                classes.push(Class::I);
                                let here = classes.len() as V - 1;
                                out.push(Inst::Frame(here, slot, whole));
                                (*addr, *off) = (here, 0);
                            }
                        }
                    }
                }
                Inst::Bin(Op::Add | Op::Sub, d, _, Rhs::Imm(_)) => {
                    let d = *d;
                    if made.contains_key(&d)
                        && let (Base::Slot(slot), off) = root(d)
                        && let Ok(off) = i32::try_from(off)
                    {
                        inst = Inst::Frame(d, slot, off);
                    }
                }
                _ => {}
            }
            out.push(inst);
        }
        block.insts = out;
    }
    func.classes = classes;
}

/// Takes out the instructions whose results nothing reads, until none is left.
pub fn remove_dead(func: &mut Func) {
    loop {
        let mut used: HashSet<V> = HashSet::new();
        let mut note = |v: V| {
            used.insert(v);
        };
        for param in &func.params {
            param.each(&mut note);
        }
        for block in &func.blocks {
            for inst in &block.insts {
                inst.regs(&mut note, &mut |_| {});
            }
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
        let mut removed = false;
        for block in &mut func.blocks {
            block.insts.retain(|inst| {
                let mut live = inst.has_effect();
                inst.regs(&mut |_| {}, &mut |v| live |= used.contains(&v));
                removed |= !live;
                live
            });
        }
        if !removed {
            return;
        }
    }
}

/// Writes moves that happen at once as moves one after another: a move whose target no other
/// move reads goes first, and a ring of moves is broken through a register of its own.
pub fn sequence(func: &mut Func, mut moves: Vec<(V, V)>) -> Vec<Inst> {
    let mut out = Vec::new();
    moves.retain(|(dst, src)| dst != src);
    while !moves.is_empty() {
        if let Some(at) = (0..moves.len()).find(|&at| !moves.iter().any(|&(_, src)| src == moves[at].0)) {
            let (dst, src) = moves.remove(at);
            out.push(Inst::Copy(dst, src));
        } else {
            let (dst, _) = moves[0];
            let saved = func.fresh(func.classes[dst as usize]);
            out.push(Inst::Copy(saved, dst));
            for (_, src) in &mut moves {
                if *src == dst {
                    *src = saved;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(moves: &[(V, V)]) -> Vec<u32> {
        let mut func = Func {
            name: String::new(),
            global: false,
            params: Vec::new(),
            blocks: Vec::new(),
            order: Vec::new(),
            classes: vec![Class::I; 4],
            slots: Vec::new(),
            volatile: false,
        };
        let insts = sequence(&mut func, moves.to_vec());
        let mut values: Vec<u32> = (0..8).map(|n| 100 + n).collect();
        for inst in insts {
            let Inst::Copy(dst, src) = inst else { unreachable!() };
            values[dst as usize] = values[src as usize];
        }
        values.truncate(4);
        values
    }

    #[test]
    fn moves_at_once() {
        assert_eq!(run(&[(0, 1), (1, 0)]), [101, 100, 102, 103]);
        assert_eq!(run(&[(0, 1), (1, 2), (2, 0)]), [101, 102, 100, 103]);
        assert_eq!(run(&[(0, 1), (1, 2), (3, 0)]), [101, 102, 102, 100]);
        assert_eq!(run(&[(0, 0), (1, 0), (2, 0)]), [100, 100, 100, 103]);
        assert_eq!(run(&[(0, 1), (1, 0), (2, 0), (3, 1)]), [101, 100, 100, 101]);
    }
}
