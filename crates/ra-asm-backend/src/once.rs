//! Each value worked out once: what a block has already made it does not make again.
//!
//! Every register gets the number of the value it holds, and an instruction that only computes
//! is known by what it does and the numbers of what it reads. Two of the same key make the same
//! value, so the second becomes a move from the register that still holds the first. A load is
//! known by the number of its address, its displacement and its width, for as long as no store
//! that may be to the same bytes, no call and no inline assembly comes between; a store says
//! what its place holds, so a load of the place after it reads no memory. A function with a
//! `volatile` access keeps every load.
//!
//! The numbers also carry how many low bits a value can have, so a widening of what is already
//! that narrow, and a mask of bits that cannot be set, are moves too.
//!
//! What is known goes with the blocks as far as it stays true. A block starts with what the
//! block that dominates it knew at its end, less the registers that a block on a way from
//! there to here writes, and less all of memory where one of those blocks stores, calls or has
//! an inline assembly. A block with too many on the ways to it starts with nothing.
//!
//! A register that holds a value is one the allocator has less, so a number and an address of
//! the frame are only taken from a register that got them in the same block with no call
//! since. And a move is an instruction: where one would stay, between registers that are not
//! both written once, only what goes through memory or takes more than a cheap instruction is
//! taken from the register that has it.
//!
//! The moves that are left are for [`crate::lir::forward_copies`], which this ends with, and
//! what nothing reads after it for [`crate::lir::remove_dead`].

use std::collections::{HashMap, HashSet};

use crate::lir::{B, Class, Conv, Func, Inst, Mem, Op, Rhs, Term, V};
use crate::target::Caps;

/// The number of a value. Two registers of one number hold the same bits, and are of one class.
type N = u32;

/// The second operand of an operation: a value, or a number in the instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Arg {
    N(N),
    Imm(u32),
}

/// What an instruction computes, by the numbers of what it reads. The operations are by their
/// places in their enumerations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Const(u64),
    FConst(u32),
    DConst(u64),
    /// A symbol, by its number here, and what is added.
    Addr(u32, i32),
    Frame(u32, i32),
    EntrySp,
    Bin(u8, N, Arg),
    Cmp(u8, N, Arg),
    Div(bool, N, N),
    Clz(N, u8),
    Ext(N, u8, bool),
    Fma(N, N, N),
    FCmp(bool, N, N),
    Select(N, N, N),
    FBin(u8, N, N),
    FNeg(N),
    FAbs(N),
    /// With the class of what is converted.
    Conv(u8, N, Class),
}

/// What an address is known to point into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Slot(u32),
    Symbol(u32),
    Other,
}

/// What a place in memory holds: the value a load of it gave, or the value that was stored
/// there, of which a load gives as many bits as the place has.
#[derive(Debug, Clone, Copy)]
struct Known {
    value: N,
    stored: bool,
    origin: Origin,
    /// The bytes of the place: from the slot's or the symbol's start, or else from the address.
    from: i64,
    to: i64,
}

/// What is known at a place in a block.
#[derive(Debug, Clone, Default)]
struct Local {
    numbers: HashMap<V, N>,
    made: HashMap<(Key, Class), N>,
    /// A register that held each value when it was made.
    holders: HashMap<N, V>,
    memory: HashMap<(N, i32, u8), Known>,
    /// The values made in this block since its last call.
    near: HashSet<N>,
}

struct Pass<'a> {
    caps: Caps,
    classes: &'a [Class],
    once: Vec<bool>,
    /// The block that writes each register that is written once, when its instruction is past.
    home: Vec<Option<B>>,
    next: N,
    /// The block being read.
    at: B,
    /// The blocks as the tree of dominators numbers them: one dominates another where its two
    /// numbers are around the other's.
    enter: Vec<u32>,
    leave: Vec<u32>,
    /// The bits a value can have, from the lowest; the numbers that are constants; and where
    /// the addresses point.
    narrow: HashMap<N, u32>,
    consts: HashMap<N, u64>,
    origins: HashMap<N, (Origin, i64)>,
    symbols: HashMap<String, u32>,
    /// The slots whose address something other than a load or a store has.
    escaped: Vec<bool>,
    /// No access of the function is `volatile`.
    memory: bool,
    /// The registers a move reads.
    moved: Vec<bool>,
}

fn bits(mem: Mem) -> u32 {
    match mem {
        Mem::I8 => 8,
        Mem::I16 => 16,
        Mem::I32 | Mem::F32 => 32,
        Mem::I64 | Mem::F64 => 64,
    }
}

/// Whether a move is cheaper than the instruction. Where it is not, a second one is only taken
/// out where the move goes away too.
fn costly(key: Key) -> bool {
    match key {
        Key::Const(_) | Key::Frame(..) | Key::EntrySp | Key::Clz(..) | Key::Ext(..) | Key::FNeg(_) | Key::FAbs(_) => false,
        Key::Bin(op, ..) => op == Op::Mul as u8,
        Key::Conv(conv, ..) => conv != Conv::Widen as u8,
        _ => true,
    }
}

/// Whether a value is made of nothing: a number, or an address of the frame. The instruction
/// is the target's to fold into what reads it, and a register that held it from far off would
/// be one the allocator is short of.
fn leaf(key: Key) -> bool {
    matches!(key, Key::Const(_) | Key::Frame(..) | Key::EntrySp)
}

/// Whether one instruction makes a value from nothing: an address of the frame, and a number
/// that is sixteen bits with their sign carried up, or such bits above sixteen zeros. It is
/// not taken from another register where a move reads either of the two: a move to a register
/// written again would stay and tie the registers together, where the instruction itself
/// would have written that register, and it is no more than the move.
fn single(key: Key) -> bool {
    match key {
        Key::Const(value) => {
            let value = value as i64;
            value == i64::from(value as i32) && (value == i64::from(value as i16) || value & 0xffff == 0)
        }
        Key::Frame(..) | Key::EntrySp => true,
        _ => false,
    }
}

impl Pass<'_> {
    fn fresh(&mut self) -> N {
        self.next += 1;
        self.next
    }

    fn class(&self, v: V) -> Class {
        self.classes[v as usize]
    }

    fn dominates(&self, a: B, b: B) -> bool {
        self.enter[a] <= self.enter[b] && self.leave[b] <= self.leave[a]
    }

    /// Whether a register holds here what its one instruction wrote: that instruction is past,
    /// in this block or in one every path here goes through.
    fn steady(&self, v: V) -> bool {
        self.once[v as usize] && self.home[v as usize].is_some_and(|home| self.dominates(home, self.at))
    }

    /// The value a register holds: one not seen before where nothing here wrote it.
    fn number(&mut self, v: V, local: &mut Local) -> N {
        if let Some(&n) = local.numbers.get(&v) {
            return n;
        }
        let n = self.fresh();
        local.numbers.insert(v, n);
        // What the register came here with is in it: but one that is written once and whose
        // instruction is not past is not one to send readers to, who may come after it.
        if !self.once[v as usize] || self.steady(v) {
            local.holders.insert(n, v);
        }
        n
    }

    /// A register that holds the value here.
    fn holder(n: N, local: &Local) -> Option<V> {
        local.holders.get(&n).copied().filter(|r| local.numbers.get(r) == Some(&n))
    }

    fn define(&mut self, d: V, n: N, local: &mut Local) {
        if self.once[d as usize] {
            self.home[d as usize] = Some(self.at);
        }
        local.numbers.insert(d, n);
        // A register written once is the better one to read from: the move from it goes away.
        if Self::holder(n, local).is_none_or(|r| !self.once[r as usize] && self.once[d as usize]) {
            local.holders.insert(n, d);
        }
    }

    /// Every register the instruction writes holds something not seen before.
    fn unknown(&mut self, inst: &Inst, local: &mut Local) {
        let mut written = Vec::new();
        inst.regs(&mut |_| {}, &mut |v| written.push(v));
        for d in written {
            let n = self.fresh();
            self.define(d, n, local);
        }
    }

    /// A number in an instruction as the register it is compared or combined with reads it.
    fn imm(&self, value: u32) -> u64 {
        if self.caps.word == 64 { i64::from(value as i32) as u64 } else { u64::from(value) }
    }

    fn arg(&mut self, rhs: Rhs, local: &mut Local) -> Arg {
        match rhs {
            Rhs::Imm(value) => Arg::Imm(value),
            Rhs::V(v) => {
                let n = self.number(v, local);
                match self.consts.get(&n) {
                    Some(&value) if self.imm(value as u32) == value => Arg::Imm(value as u32),
                    _ => Arg::N(n),
                }
            }
        }
    }

    fn width(&self, n: N) -> u32 {
        self.narrow.get(&n).copied().unwrap_or(self.caps.word)
    }

    fn arg_width(&self, arg: Arg) -> u32 {
        match arg {
            Arg::N(n) => self.width(n),
            Arg::Imm(value) => 64 - self.imm(value).leading_zeros(),
        }
    }

    /// The key of an instruction that only computes one register, and that register.
    fn key(&mut self, inst: &Inst, local: &mut Local) -> Option<(Key, V)> {
        let mut n = |pass: &mut Self, v: V| pass.number(v, local);
        Some(match *inst {
            Inst::Const(d, value) => (Key::Const(u64::from(value)), d),
            Inst::Const64(d, value) => (Key::Const(value), d),
            Inst::FConst(d, value) => (Key::FConst(value), d),
            Inst::DConst(d, value) => (Key::DConst(value), d),
            Inst::Addr(d, ref symbol, addend) => {
                let next = self.symbols.len() as u32;
                (Key::Addr(*self.symbols.entry(symbol.clone()).or_insert(next), addend), d)
            }
            Inst::Frame(d, slot, off) => (Key::Frame(slot, off), d),
            Inst::EntrySp(d) => (Key::EntrySp, d),
            Inst::Bin(op, d, a, b) => {
                let a = n(self, a);
                let b = self.arg(b, local);
                let either = matches!(op, Op::Add | Op::Mul | Op::And | Op::Or | Op::Xor);
                let first = Arg::N(a);
                // The operands in one order where the order is nothing, a number last.
                let (a, b) = match (self.consts.get(&a), b) {
                    (Some(&value), Arg::N(b)) if either && self.imm(value as u32) == value => (b, Arg::Imm(value as u32)),
                    (_, Arg::N(b)) if either && b < a => (b, first),
                    _ => (a, b),
                };
                (Key::Bin(op as u8, a, b), d)
            }
            Inst::Cmp(cond, d, a, b) => (Key::Cmp(cond as u8, n(self, a), self.arg(b, local)), d),
            Inst::Div { signed, dst, a, b } => (Key::Div(signed, n(self, a), n(self, b)), dst),
            Inst::Clz { dst, src, bits } => (Key::Clz(n(self, src), bits), dst),
            Inst::Ext { dst, src, bits, signed } => (Key::Ext(n(self, src), bits, signed), dst),
            Inst::Fma { dst, a, b, c } => (Key::Fma(n(self, a), n(self, b), n(self, c)), dst),
            Inst::FCmp { gt, dst, a, b } => (Key::FCmp(gt, n(self, a), n(self, b)), dst),
            Inst::Select { dst, cond, a, b } => (Key::Select(n(self, cond), n(self, a), n(self, b)), dst),
            Inst::FBin(op, d, a, b) => (Key::FBin(op as u8, n(self, a), n(self, b)), d),
            Inst::FNeg(d, s) => (Key::FNeg(n(self, s)), d),
            Inst::FAbs(d, s) => (Key::FAbs(n(self, s)), d),
            Inst::Conv(conv, d, s) => (Key::Conv(conv as u8, n(self, s), self.class(s)), d),
            _ => return None,
        })
    }

    /// The operand an instruction only hands on: a widening of what is that narrow already, and
    /// a mask that has every bit the other operand can have.
    fn same(&mut self, inst: &Inst, local: &mut Local) -> Option<V> {
        let low = |width: u32| if width >= 64 { u64::MAX } else { (1 << width) - 1 };
        let src = match *inst {
            Inst::Ext { src, bits, signed, .. } => {
                let n = self.number(src, local);
                let width = self.width(n);
                (width + u32::from(signed) <= u32::from(bits)).then_some(src)
            }
            Inst::Bin(Op::And, _, a, b) => {
                let (an, bn) = (self.number(a, local), self.arg(b, local));
                let mask = match bn {
                    Arg::Imm(value) => Some(self.imm(value)),
                    Arg::N(n) => self.consts.get(&n).copied(),
                };
                let kept = low(self.width(an));
                match (mask, self.consts.get(&an), b) {
                    (Some(mask), ..) if mask & kept == kept => Some(a),
                    (_, Some(&mask), Rhs::V(b)) if mask & low(self.arg_width(bn)) == low(self.arg_width(bn)) => Some(b),
                    _ => None,
                }
            }
            _ => None,
        }?;
        // A register written once whose instruction is not past holds what no one wrote: what
        // reads the result must not be sent to read it.
        (!self.once[src as usize] || self.steady(src)).then_some(src)
    }

    /// What a value newly made is known to be.
    fn learn(&mut self, key: Key, class: Class, n: N) {
        let word = self.caps.word;
        let width = match key {
            Key::Const(value) => {
                self.consts.insert(n, value);
                Some(64 - value.leading_zeros())
            }
            Key::Frame(slot, off) => {
                self.origins.insert(n, (Origin::Slot(slot), i64::from(off)));
                None
            }
            Key::Addr(symbol, addend) => {
                self.origins.insert(n, (Origin::Symbol(symbol), i64::from(addend)));
                None
            }
            Key::Ext(src, bits, false) => Some(self.width(src).min(u32::from(bits))),
            Key::Cmp(..) | Key::FCmp(..) => Some(1),
            Key::Clz(..) => Some(7),
            Key::Select(_, a, b) if class == Class::I => Some(self.width(a).max(self.width(b))),
            // The bits of a single come through memory as a load's do.
            Key::Conv(conv, _, Class::F) if conv == Conv::Bits as u8 && word == 64 && self.caps.loads_zero => Some(32),
            Key::Bin(op, a, b) => {
                let (wa, wb) = (self.width(a), self.arg_width(b));
                if let (Some(&(origin, off)), Arg::Imm(by)) = (self.origins.get(&a), b) {
                    let by = self.imm(by) as i64;
                    if op == Op::Add as u8 {
                        self.origins.insert(n, (origin, off.wrapping_add(by)));
                    } else if op == Op::Sub as u8 {
                        self.origins.insert(n, (origin, off.wrapping_sub(by)));
                    }
                }
                let count = match b {
                    Arg::Imm(count) if count < word => Some(count),
                    _ => None,
                };
                if op == Op::And as u8 {
                    Some(wa.min(wb))
                } else if op == Op::Or as u8 || op == Op::Xor as u8 {
                    Some(wa.max(wb))
                } else if op == Op::Lshr as u8 {
                    count.map(|count| wa.saturating_sub(count))
                } else if op == Op::Shl as u8 {
                    count.map(|count| wa + count)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(width) = width
            && width < word
        {
            self.narrow.insert(n, width);
        }
    }

    /// An instruction that only computes: taken out where a register holds its value already.
    fn value(&mut self, inst: Inst, key: Key, d: V, local: &mut Local, out: &mut Vec<Inst>) {
        let class = self.class(d);
        if let Some(src) = self.same(&inst, local) {
            if src != d {
                let n = self.number(src, local);
                out.push(Inst::Copy(d, src));
                self.define(d, n, local);
            }
            return;
        }
        let full = (key, class);
        let Some(n) = local.made.get(&full).copied() else {
            let n = self.fresh();
            self.learn(key, class, n);
            local.made.insert(full, n);
            out.push(inst);
            self.define(d, n, local);
            local.near.insert(n);
            return;
        };
        match Self::holder(n, local) {
            Some(r) if r == d => return,
            Some(r) if single(key) && (self.moved[d as usize] || self.moved[r as usize]) => {
                out.push(inst);
                self.define(d, n, local);
            }
            // A move between two registers written once is no instruction in the end; any other
            // move is one, and must cost less than what it is there for.
            Some(r)
                if self.class(r) == class
                    && (costly(key) || self.once[d as usize] && self.once[r as usize] && (!leaf(key) || local.near.contains(&n))) =>
            {
                out.push(Inst::Copy(d, r));
                self.define(d, n, local);
            }
            _ => {
                out.push(inst);
                self.define(d, n, local);
                // The value is here again, and nearer in this register than in the first.
                local.holders.insert(n, d);
                local.near.insert(n);
            }
        }
    }

    fn known(&self, address: N, off: i32, mem: Mem, value: N, stored: bool) -> Known {
        let (origin, base) = self.origins.get(&address).copied().unwrap_or((Origin::Other, 0));
        let from = base.wrapping_add(i64::from(off));
        Known { value, stored, origin, from, to: from + i64::from(bits(mem) / 8) }
    }

    /// Whether a store may change what a place is known to hold.
    fn alias(&self, address: N, store: &Known, base: N, place: &Known) -> bool {
        let overlap = store.from < place.to && place.from < store.to;
        match (store.origin, place.origin) {
            (Origin::Slot(a), Origin::Slot(b)) | (Origin::Symbol(a), Origin::Symbol(b)) => a == b && overlap,
            (Origin::Slot(_), Origin::Symbol(_)) | (Origin::Symbol(_), Origin::Slot(_)) => false,
            (Origin::Slot(slot), Origin::Other) | (Origin::Other, Origin::Slot(slot)) => self.escaped[slot as usize],
            (Origin::Symbol(_), Origin::Other) | (Origin::Other, Origin::Symbol(_)) => true,
            (Origin::Other, Origin::Other) => address != base || overlap,
        }
    }

    fn load(&mut self, inst: Inst, local: &mut Local, out: &mut Vec<Inst>) {
        let Inst::Load { dst, addr, off, mem } = inst else { unreachable!("a load") };
        let address = self.number(addr, local);
        let place = (address, off, mem as u8);
        let class = self.class(dst);
        let word = self.caps.word;
        if let Some(known) = local.memory.get(&place).copied()
            && let Some(r) = Self::holder(known.value, local)
            && self.class(r) == class
        {
            // A place as wide as the register gives back the register that was stored.
            let whole = match mem {
                Mem::I8 | Mem::I16 => false,
                Mem::I32 | Mem::I64 => bits(mem) == word,
                Mem::F32 => class == Class::F,
                Mem::F64 => class == Class::D,
            };
            if !known.stored || whole {
                if r != dst {
                    out.push(Inst::Copy(dst, r));
                    self.define(dst, known.value, local);
                }
                return;
            }
            if class == Class::I && bits(mem) < word && self.caps.loads_zero {
                let width = bits(mem) as u8;
                let narrowed = Inst::Ext { dst, src: r, bits: width, signed: false };
                self.value(narrowed, Key::Ext(known.value, width, false), dst, local, out);
                if let (Some(value), Some(known)) = (local.numbers.get(&dst).copied(), local.memory.get_mut(&place)) {
                    (known.value, known.stored) = (value, false);
                }
                return;
            }
        }
        let n = self.fresh();
        if class == Class::I && bits(mem) < word && self.caps.loads_zero {
            self.narrow.insert(n, bits(mem));
        }
        out.push(inst);
        self.define(dst, n, local);
        if self.memory {
            local.memory.insert(place, self.known(address, off, mem, n, false));
        }
    }

    fn inst(&mut self, inst: Inst, local: &mut Local, out: &mut Vec<Inst>) {
        match inst {
            Inst::Copy(d, s) => {
                if d != s {
                    let n = if self.class(d) == self.class(s) { self.number(s, local) } else { self.fresh() };
                    self.define(d, n, local);
                }
                out.push(inst);
            }
            Inst::Load { .. } => self.load(inst, local, out),
            Inst::Store { src, addr, off, mem } => {
                let (address, value) = (self.number(addr, local), self.number(src, local));
                let store = self.known(address, off, mem, value, true);
                local.memory.retain(|&(base, ..), place| !self.alias(address, &store, base, place));
                if self.memory {
                    local.memory.insert((address, off, mem as u8), store);
                }
                out.push(inst);
            }
            Inst::Call { .. } => {
                // The callee writes where it has an address to: not a slot that gave none.
                local.memory.retain(|_, place| matches!(place.origin, Origin::Slot(slot) if !self.escaped[slot as usize]));
                local.near.clear();
                self.unknown(&inst, local);
                out.push(inst);
            }
            Inst::Asm { .. } => {
                local.memory.clear();
                self.unknown(&inst, local);
                out.push(inst);
            }
            _ => match self.key(&inst, local) {
                Some((key, d)) => self.value(inst, key, d, local, out),
                None => {
                    self.unknown(&inst, local);
                    out.push(inst);
                }
            },
        }
    }
}

/// The slots whose address is more than the place of loads and stores: what is known of such a
/// slot, a store through any other address and a call may change.
fn escaped(func: &Func, once: &[bool]) -> Vec<bool> {
    let mut escaped = vec![false; func.slots.len()];
    let mut places: HashMap<V, u32> = HashMap::new();
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        if let Inst::Frame(d, slot, _) = *inst {
            if once[d as usize] {
                places.insert(d, slot);
            } else {
                escaped[slot as usize] = true;
            }
        }
    }
    let mut leak = |v: V| {
        if let Some(&slot) = places.get(&v) {
            escaped[slot as usize] = true;
        }
    };
    for block in &func.blocks {
        for inst in &block.insts {
            match inst {
                Inst::Load { .. } => {}
                Inst::Store { src, .. } => leak(*src),
                _ => inst.regs(&mut leak, &mut |_| {}),
            }
        }
        match &block.term {
            Term::Br(_, a, b, ..) => {
                leak(*a);
                if let Rhs::V(b) = b {
                    leak(*b);
                }
            }
            Term::Ret(Some(value)) => value.each(&mut leak),
            _ => {}
        }
    }
    escaped
}

/// The blocks a path from the entry reaches, each after the block that dominates it, with that
/// block; and the two numbers of each in the tree of dominators.
fn dominators(func: &Func, entry: B) -> (Vec<(B, B)>, Vec<Vec<B>>, Vec<u32>, Vec<u32>) {
    let count = func.blocks.len();
    let succs: Vec<Vec<B>> = func.blocks.iter().map(|block| block.term.targets()).collect();
    let mut seen = vec![false; count];
    let mut post: Vec<B> = Vec::new();
    let mut stack = vec![(entry, 0usize)];
    seen[entry] = true;
    while let Some(top) = stack.last_mut() {
        let (block, next) = *top;
        if let Some(&to) = succs[block].get(next) {
            top.1 += 1;
            if !seen[to] {
                seen[to] = true;
                stack.push((to, 0));
            }
        } else {
            post.push(block);
            stack.pop();
        }
    }
    let mut rank = vec![usize::MAX; count];
    for (n, &block) in post.iter().enumerate() {
        rank[block] = n;
    }
    let mut preds: Vec<Vec<B>> = vec![Vec::new(); count];
    for &block in &post {
        for &to in &succs[block] {
            if !preds[to].contains(&block) {
                preds[to].push(block);
            }
        }
    }
    // Each block's dominator is where the dominators of the blocks before it meet, found anew
    // until none moves.
    let mut idom = vec![usize::MAX; count];
    idom[entry] = entry;
    let mut moved = true;
    while moved {
        moved = false;
        for &block in post.iter().rev().filter(|&&block| block != entry) {
            let mut meet = usize::MAX;
            for &pred in preds[block].iter().filter(|&&pred| idom[pred] != usize::MAX) {
                if meet == usize::MAX {
                    meet = pred;
                    continue;
                }
                let (mut a, mut b) = (meet, pred);
                while a != b {
                    while rank[a] < rank[b] {
                        a = idom[a];
                    }
                    while rank[b] < rank[a] {
                        b = idom[b];
                    }
                }
                meet = a;
            }
            if idom[block] != meet {
                idom[block] = meet;
                moved = true;
            }
        }
    }
    let mut children: Vec<Vec<B>> = vec![Vec::new(); count];
    for &block in post.iter().rev().filter(|&&block| block != entry) {
        children[idom[block]].push(block);
    }
    let (mut enter, mut leave) = (vec![u32::MAX; count], vec![0u32; count]);
    let mut walk = Vec::new();
    let mut clock = 0u32;
    let mut stack = vec![(entry, 0usize)];
    enter[entry] = 0;
    walk.push((entry, entry));
    while let Some(top) = stack.last_mut() {
        let (block, next) = *top;
        clock += 1;
        if let Some(&child) = children[block].get(next) {
            top.1 += 1;
            enter[child] = clock;
            walk.push((child, block));
            stack.push((child, 0));
        } else {
            leave[block] = clock;
            stack.pop();
        }
    }
    (walk, preds, enter, leave)
}

/// The most blocks on the ways from a dominator to a block for the block to start with what the
/// dominator knew.
const WAYS: usize = 48;

/// The most that is copied, in registers and values, from the ends of blocks to the starts of
/// others in one function: past it a block starts with nothing, and the time stays in bounds.
const COPIED: usize = 1 << 24;

/// The blocks on the ways from a block's dominator to it, none of which is the dominator: the
/// block itself is one where a way comes back round to it.
fn between(block: B, before: B, preds: &[Vec<B>]) -> Option<Vec<B>> {
    let mut found: Vec<B> = Vec::new();
    let mut stack = preds[block].clone();
    while let Some(at) = stack.pop() {
        if at == before || found.contains(&at) {
            continue;
        }
        if found.len() == WAYS {
            return None;
        }
        found.push(at);
        stack.extend(&preds[at]);
    }
    Some(found)
}

/// Has each block make once what it and the blocks every way to it goes through made before,
/// as the module's page says. `caps` is the processor's: the bits of its registers, and whether
/// its narrow loads leave the rest of a register zero.
pub(crate) fn once(func: &mut Func, caps: Caps) {
    let Some(&entry) = func.order.first() else { return };
    let count = func.classes.len();
    let once: Vec<bool> = crate::lir::writes(func).iter().map(|&writes| writes == 1).collect();
    let (walk, preds, enter, leave) = dominators(func, entry);
    // What each block writes, and whether it may change memory.
    let mut written: Vec<Vec<V>> = Vec::new();
    let mut effects: Vec<bool> = Vec::new();
    for block in &func.blocks {
        let mut defs = Vec::new();
        for inst in &block.insts {
            inst.regs(&mut |_| {}, &mut |v| defs.push(v));
        }
        written.push(defs);
        effects.push(block.insts.iter().any(|inst| matches!(inst, Inst::Store { .. } | Inst::Call { .. } | Inst::Asm { .. })));
    }
    let mut moved = vec![false; count];
    for inst in func.blocks.iter().flat_map(|block| &block.insts) {
        if let Inst::Copy(_, s) = *inst {
            moved[s as usize] = true;
        }
    }
    let classes = std::mem::take(&mut func.classes);
    let mut pass = Pass {
        caps,
        classes: &classes,
        escaped: escaped(func, &once),
        once,
        home: vec![None; count],
        next: 0,
        at: entry,
        enter,
        leave,
        narrow: HashMap::new(),
        consts: HashMap::new(),
        origins: HashMap::new(),
        symbols: HashMap::new(),
        memory: !func.volatile,
        moved,
    };
    // A parameter no instruction writes holds what the caller gave, everywhere.
    for param in &func.params {
        param.each(&mut |v| {
            if pass.once[v as usize] {
                pass.home[v as usize] = Some(entry);
            }
        });
    }
    let ways: Vec<Option<Vec<B>>> = walk.iter().map(|&(block, before)| (block != entry).then(|| between(block, before, &preds))?).collect();
    // What each block knew at its end, and how many blocks are still to start with it.
    let mut ends: Vec<Option<(Local, usize)>> = (0..func.blocks.len()).map(|_| None).collect();
    let mut heirs = vec![0usize; func.blocks.len()];
    for (&(_, before), ways) in walk.iter().zip(&ways) {
        heirs[before] += usize::from(ways.is_some());
    }
    let mut copied = 0usize;
    for (&(block, before), ways) in walk.iter().zip(&ways) {
        let mut local = Local::default();
        if let Some(ways) = ways
            && let Some((end, left)) = &mut ends[before]
        {
            *left -= 1;
            if *left == 0 {
                local = std::mem::take(end);
            } else if copied + end.numbers.len() + end.made.len() <= COPIED {
                copied += end.numbers.len() + end.made.len();
                local = end.clone();
            }
            local.near.clear();
            for &way in ways {
                for v in &written[way] {
                    local.numbers.remove(v);
                }
                if effects[way] {
                    local.memory.clear();
                }
            }
        }
        pass.at = block;
        let insts = std::mem::take(&mut func.blocks[block].insts);
        let mut out = Vec::with_capacity(insts.len());
        for inst in insts {
            pass.inst(inst, &mut local, &mut out);
        }
        func.blocks[block].insts = out;
        if heirs[block] > 0 {
            ends[block] = Some((local, heirs[block]));
        }
    }
    func.classes = classes;
    crate::lir::forward_copies(func);
}
