//! What stays the same in a loop is made once before it.
//!
//! A loop is a block that is before every block of a ring of them on every path (its header)
//! and the blocks that reach a jump back to it without passing it. An instruction of a loop is
//! moved to the block before the header where it only computes (it reads no memory, cannot stop
//! the program, and is no division), where what it writes is written nowhere else in the
//! function, and where nothing it reads is written in the loop: it made the same value on every
//! pass, and now makes it once. It is made even when the loop would not have come to it, which
//! costs an instruction and changes nothing, since nothing else writes its register.
//!
//! A number an instruction of the loop carries, too wide for the instruction itself, becomes a
//! register made before the loop in the same way.
//!
//! A value made before a loop holds a register through all of it. The pass counts, as the
//! allocator will, the registers that stand in a value's way at each block, and moves a value
//! only while there is room left where it will live; the values that take several instructions
//! to make go first, and the inner loops before the ones round them, so that a value goes out
//! of one loop after another for as long as there is room. A value that would cost nothing
//! where it is (a number every reader takes in its own instruction, the address of a place in
//! the frame that only loads and stores read, a value that is only moved to another register)
//! stays.
//!
//! The other way round, a number or an address made once far from a loop lives so long that the
//! allocator may leave it no register, and then makes it again at every instruction that reads
//! it. Where that is likely, the loop gets one of its own, made just before it, which lives no
//! further than the loop does.

use std::collections::{HashMap, HashSet};

use crate::lir::{AsmPlace, B, Block, Callee, Class, FOp, Func, Inst, Op, Rhs, Term, V};

/// How a loop reads a register.
#[derive(Default, Clone, Copy)]
struct Reads {
    /// By an instruction that needs it in a register.
    real: bool,
    /// By a move to another register, or to where a call takes an argument.
    copy: bool,
    /// As the address of a load or a store.
    addr: bool,
    /// As an operand a number could be, of these operations.
    ops: u16,
    /// The place of the last block of the loop that reads it.
    last: u32,
}

/// The bit in [`Reads::ops`] of a comparison, after those of the operations.
const COMPARE: u16 = 1 << 15;
const OPS: [Op; 9] = [Op::Add, Op::Sub, Op::Mul, Op::And, Op::Or, Op::Xor, Op::Shl, Op::Lshr, Op::Ashr];

fn op_bit(op: Op) -> u16 {
    1 << OPS.iter().position(|&other| other == op).expect("every operation is listed")
}

struct Loop {
    header: B,
    /// The blocks, in the order of their numbers.
    blocks: Vec<B>,
}

struct Pass<'a, F> {
    func: &'a mut Func,
    word: u32,
    room: [[u32; 2]; 2],
    takes: F,
    writes: Vec<u32>,
    preds: Vec<Vec<B>>,
    /// The place of each block in the layout as the pass found it: the odd numbers, so that a
    /// block put between two has a place of its own.
    pos: Vec<u32>,
    /// How many of the blocks before each place call.
    calls: Vec<u32>,
    /// How many times each register is read.
    read: Vec<u32>,
    /// What makes each register that is written once, of nothing.
    remade: HashMap<V, Inst>,
    /// Whether each register asked about is likely to lose its register of the machine.
    crowded: HashMap<V, bool>,
    /// The registers some loop no longer reads, having its own.
    left: HashSet<V>,
    /// From the first place to the last where each register is written, read or alive.
    range: Vec<(u32, u32)>,
    /// The registers that live from block to block, by the place each ends at.
    ending: Vec<Vec<V>>,
    loops: Vec<Loop>,
}

/// The number of an operand as the machine's word holds it.
fn wide(number: u32) -> i64 {
    i64::from(number as i32)
}

fn term_reads(term: &Term, f: &mut impl FnMut(V)) {
    match term {
        Term::Br(_, a, b, ..) => {
            f(*a);
            if let Rhs::V(b) = b {
                f(*b);
            }
        }
        Term::Ret(Some(value)) => value.each(f),
        _ => {}
    }
}

fn retarget(term: &mut Term, from: B, to: B) {
    match term {
        Term::Jump(target) if *target == from => *target = to,
        Term::Br(.., then, otherwise) => {
            for target in [then, otherwise] {
                if *target == from {
                    *target = to;
                }
            }
        }
        _ => {}
    }
}

/// The instruction with another register to write, if it makes its value of nothing.
fn remade(inst: &Inst, d: V) -> Option<Inst> {
    Some(match inst {
        Inst::Const(_, number) => Inst::Const(d, *number),
        Inst::Const64(_, number) => Inst::Const64(d, *number),
        Inst::FConst(_, bits) => Inst::FConst(d, *bits),
        Inst::DConst(_, bits) => Inst::DConst(d, *bits),
        Inst::Addr(_, symbol, addend) => Inst::Addr(d, symbol.clone(), *addend),
        Inst::Frame(_, slot, off) => Inst::Frame(d, *slot, *off),
        Inst::EntrySp(_) => Inst::EntrySp(d),
        _ => return None,
    })
}

/// How much of the room is left for what the blocks themselves need, where a value that one
/// instruction makes is moved.
const SPARE: u32 = 2;

/// Whether the instruction only computes, at no great cost, whatever its operands hold.
fn movable(inst: &Inst) -> bool {
    match inst {
        Inst::Const(..)
        | Inst::Const64(..)
        | Inst::FConst(..)
        | Inst::DConst(..)
        | Inst::Addr(..)
        | Inst::Frame(..)
        | Inst::EntrySp(_)
        | Inst::Copy(..)
        | Inst::Bin(..)
        | Inst::AddWide { .. }
        | Inst::MulWide { .. }
        | Inst::Clz { .. }
        | Inst::Fma { .. }
        | Inst::Ext { .. }
        | Inst::Cmp(..)
        | Inst::FCmp { .. }
        | Inst::Select { .. }
        | Inst::FNeg(..)
        | Inst::FAbs(..)
        | Inst::Conv(..)
        | Inst::DBits { .. }
        | Inst::BitsD { .. } => true,
        Inst::FBin(op, ..) => *op != FOp::Div,
        Inst::Div { .. } | Inst::Trap | Inst::Asm { .. } | Inst::Load { .. } | Inst::Store { .. } | Inst::Call { .. } => false,
    }
}

fn note_reads(inst: &Inst, reads: &mut HashMap<V, Reads>) {
    fn at(reads: &mut HashMap<V, Reads>, v: V) -> &mut Reads {
        reads.entry(v).or_default()
    }
    match inst {
        Inst::Copy(_, s) => at(reads, *s).copy = true,
        Inst::Call { callee, args, .. } => {
            if let Callee::Register(v) = callee {
                at(reads, *v).copy = true;
            }
            for arg in args {
                arg.each(&mut |v| at(reads, v).copy = true);
            }
        }
        Inst::Asm { operands, .. } => {
            // An operand in a register the text names is moved there.
            for operand in operands {
                if let Some(v) = operand.read {
                    let read = at(reads, v);
                    if operand.place == AsmPlace::Any { read.real = true } else { read.copy = true }
                }
            }
        }
        Inst::Select { cond, a, b, .. } => {
            at(reads, *cond).real = true;
            at(reads, *a).copy = true;
            at(reads, *b).copy = true;
        }
        Inst::Load { addr, .. } => at(reads, *addr).addr = true,
        Inst::Store { src, addr, .. } => {
            at(reads, *src).real = true;
            at(reads, *addr).addr = true;
        }
        Inst::Bin(op, _, a, b) => {
            // Where the order does not matter a number on the left is as good as one on the right.
            if matches!(op, Op::Add | Op::Mul | Op::And | Op::Or | Op::Xor) {
                at(reads, *a).ops |= op_bit(*op);
            } else {
                at(reads, *a).real = true;
            }
            if let Rhs::V(b) = b {
                at(reads, *b).ops |= op_bit(*op);
            }
        }
        Inst::Cmp(_, _, a, b) => {
            at(reads, *a).real = true;
            if let Rhs::V(b) = b {
                at(reads, *b).ops |= COMPARE;
            }
        }
        _ => inst.regs(&mut |v| at(reads, v).real = true, &mut |_| {}),
    }
}

fn bit(set: &[u64], v: V) -> bool {
    set[v as usize / 64] >> (v % 64) & 1 != 0
}

fn set_bit(set: &mut [u64], v: V) {
    set[v as usize / 64] |= 1 << (v % 64);
}

/// From the first place to the last where each register is written, read or alive: what the
/// allocator will take its interval to be. The first is after the last where there is none.
fn ranges(func: &Func, pos: &[u32]) -> Vec<(u32, u32)> {
    let words = func.classes.len().div_ceil(64).max(1);
    let count = func.blocks.len();
    let (mut read, mut written) = (vec![0u64; count * words], vec![0u64; count * words]);
    for (b, block) in func.blocks.iter().enumerate() {
        let (read, written) = (&mut read[b * words..][..words], &mut written[b * words..][..words]);
        for inst in &block.insts {
            inst.regs(
                &mut |v| {
                    if !bit(written, v) {
                        set_bit(read, v);
                    }
                },
                &mut |_| {},
            );
            inst.regs(&mut |_| {}, &mut |v| set_bit(written, v));
        }
        term_reads(&block.term, &mut |v| {
            if !bit(written, v) {
                set_bit(read, v);
            }
        });
    }
    let mut live_in = read.clone();
    let mut out = vec![0u64; words];
    let mut changed = true;
    while changed {
        changed = false;
        for &b in func.order.iter().rev() {
            out.fill(0);
            for succ in func.blocks[b].term.targets() {
                for w in 0..words {
                    out[w] |= live_in[succ * words + w];
                }
            }
            for w in 0..words {
                let now = read[b * words + w] | (out[w] & !written[b * words + w]);
                if now != live_in[b * words + w] {
                    live_in[b * words + w] = now;
                    changed = true;
                }
            }
        }
    }
    let mut range = vec![(u32::MAX, 0u32); func.classes.len()];
    for &b in &func.order {
        out.fill(0);
        for succ in func.blocks[b].term.targets() {
            for w in 0..words {
                out[w] |= live_in[succ * words + w];
            }
        }
        for w in 0..words {
            let mut here = out[w] | live_in[b * words + w] | read[b * words + w] | written[b * words + w];
            while here != 0 {
                let entry = &mut range[w * 64 + here.trailing_zeros() as usize];
                *entry = (entry.0.min(pos[b]), entry.1.max(pos[b]));
                here &= here - 1;
            }
        }
    }
    range
}

/// The blocks in an order that has each after one block that goes to it, from the entry, and
/// for each of them the nearest block that every path to it passes.
fn dominators(func: &Func, entry: B, preds: &[Vec<B>]) -> (Vec<B>, Vec<Option<B>>) {
    let count = func.blocks.len();
    let mut seen = vec![false; count];
    let mut post = Vec::new();
    let mut stack = vec![(entry, 0usize)];
    seen[entry] = true;
    while let Some(&mut (b, ref mut next)) = stack.last_mut() {
        let targets = func.blocks[b].term.targets();
        if let Some(&to) = targets.get(*next) {
            *next += 1;
            if !seen[to] {
                seen[to] = true;
                stack.push((to, 0));
            }
        } else {
            post.push(b);
            stack.pop();
        }
    }
    let mut number = vec![usize::MAX; count];
    for (n, &b) in post.iter().enumerate() {
        number[b] = n;
    }
    let mut idom: Vec<Option<B>> = vec![None; count];
    idom[entry] = Some(entry);
    let mut changed = true;
    while changed {
        changed = false;
        for &b in post.iter().rev().filter(|&&b| b != entry) {
            let mut new: Option<B> = None;
            // A block that goes to this one and has none yet is later in the order: next time.
            for &p in preds[b].iter().filter(|&&p| idom[p].is_some()) {
                new = Some(match new {
                    None => p,
                    Some(mut other) => {
                        let mut p = p;
                        while p != other {
                            while number[p] < number[other] {
                                p = idom[p].expect("a block that is reached");
                            }
                            while number[other] < number[p] {
                                other = idom[other].expect("a block that is reached");
                            }
                        }
                        p
                    }
                });
            }
            if new.is_some() && idom[b] != new {
                idom[b] = new;
                changed = true;
            }
        }
    }
    post.reverse();
    (post, idom)
}

/// The loops of the function, but one whose header is the entry, the smallest first.
fn loops(func: &Func, entry: B, preds: &[Vec<B>]) -> Vec<Loop> {
    let (reached, idom) = dominators(func, entry, preds);
    let dominates = |a: B, mut b: B| {
        loop {
            if a == b {
                return true;
            }
            match idom[b] {
                Some(up) if up != b => b = up,
                _ => return false,
            }
        }
    };
    let mut bodies: HashMap<B, HashSet<B>> = HashMap::new();
    for &latch in &reached {
        for header in func.blocks[latch].term.targets() {
            if header == entry || !dominates(header, latch) {
                continue;
            }
            let body = bodies.entry(header).or_default();
            body.insert(header);
            let mut stack = vec![latch];
            while let Some(b) = stack.pop() {
                if body.insert(b) {
                    stack.extend(preds[b].iter().copied());
                }
            }
        }
    }
    let mut loops: Vec<Loop> = bodies
        .into_iter()
        .map(|(header, body)| {
            let mut blocks: Vec<B> = body.into_iter().collect();
            blocks.sort_unstable();
            Loop { header, blocks }
        })
        .collect();
    loops.sort_by_key(|one| (one.blocks.len(), one.header));
    loops
}

impl<F: Fn(Option<Op>, i64) -> bool> Pass<'_, F> {
    fn pool(&self, v: V) -> usize {
        usize::from(self.func.classes[v as usize] != Class::I)
    }

    /// How many registers stand in the way of one that lives from `start` to `end`, at the place
    /// where they are most, and whether a block of the stretch calls.
    ///
    /// The allocator, short of registers, sends to the frame the value that lives furthest. So
    /// what stands in the way are the registers that live from block to block somewhere in the
    /// stretch and end no later than it does. A register that lives in one block is not counted.
    fn held(&self, v: V, start: u32, end: u32) -> (u32, bool) {
        let pool = self.pool(v);
        // How many of them begin at each place of the stretch, and how many have ended.
        let length = (end - start + 1) as usize;
        let mut steps = vec![0i32; length + 1];
        for q in start..=end {
            for &other in &self.ending[q as usize] {
                if other != v && self.pool(other) == pool {
                    steps[self.range[other as usize].0.saturating_sub(start) as usize] += 1;
                    steps[(q - start) as usize + 1] -= 1;
                }
            }
        }
        let (mut held, mut most) = (0, 0);
        for step in &steps[..length] {
            held += step;
            most = most.max(held);
        }
        (most as u32, self.calls[end as usize + 1] > self.calls[start as usize])
    }

    /// Has the register live as far as the place too, where it would still get a register of
    /// the machine; `spare` is how much of the room is to be left.
    fn reach(&mut self, v: V, place: u32, spare: u32) -> bool {
        let (first, last) = self.range[v as usize];
        if first > last {
            self.range[v as usize] = (place, place);
            return true;
        }
        let (start, end) = (first.min(place), last.max(place));
        if (start, end) == (first, last) {
            return true;
        }
        let (held, calls) = self.held(v, start, end);
        if held + spare >= self.room[self.pool(v)][usize::from(calls)] {
            return false;
        }
        if first < last {
            self.ending[last as usize].retain(|&other| other != v);
        }
        self.ending[end as usize].push(v);
        self.range[v as usize] = (start, end);
        true
    }

    /// Whether the register, as long as it lives, is likely not to keep a register of the
    /// machine.
    fn crowded(&mut self, v: V) -> bool {
        if let Some(&known) = self.crowded.get(&v) {
            return known;
        }
        let (first, last) = self.range[v as usize];
        let known = first < last && {
            let (held, calls) = self.held(v, first, last);
            held >= self.room[self.pool(v)][usize::from(calls)]
        };
        self.crowded.insert(v, known);
        known
    }

    /// How many instructions a pass of the loop is spared if this one is made before it.
    fn gain(&self, inst: &Inst, reads: &HashMap<V, Reads>) -> u32 {
        let small = |number: i64| if (self.takes)(Some(Op::Add), number) { 1 } else { 2 };
        let (cost, number, frame) = match *inst {
            Inst::Const(_, number) => (small(wide(number)), Some(wide(number)), false),
            Inst::Const64(_, number) => (small(number as i64), Some(number as i64), false),
            Inst::FConst(..) | Inst::DConst(..) => (3, None, false),
            Inst::Addr(..) => (2, None, false),
            Inst::Frame(..) => (1, None, true),
            _ => (1, None, false),
        };
        let mut gain = 0;
        inst.regs(&mut |_| {}, &mut |d| {
            // What the loop does not read is read after it, and was made on every pass for that.
            let Some(read) = reads.get(&d) else {
                gain = cost;
                return;
            };
            let as_number = match number {
                Some(number) => {
                    OPS.iter().any(|&op| read.ops & op_bit(op) != 0 && !(self.takes)(Some(op), number))
                        || read.ops & COMPARE != 0 && !(self.takes)(None, number)
                }
                None => read.ops != 0,
            };
            if read.real || as_number || read.addr && !frame {
                gain = cost;
            } else if read.copy {
                gain = gain.max(cost - 1);
            }
        });
        gain
    }

    /// The place of the block before the loop's header, which is made only when something goes
    /// there: the one block outside the loop that goes to the header, if it goes nowhere else,
    /// and otherwise a new block between the header and the blocks outside that go to it.
    fn before(&self, at: usize) -> (Option<B>, u32) {
        let one = &self.loops[at];
        let header = one.header;
        let mut outside: Vec<B> = self.preds[header].iter().copied().filter(|p| one.blocks.binary_search(p).is_err()).collect();
        outside.sort_unstable();
        outside.dedup();
        if let [only] = outside[..]
            && self.func.blocks[only].term == Term::Jump(header)
        {
            return (Some(only), self.pos[only]);
        }
        (None, self.new_place(at, &outside).1)
    }

    /// Where in the layout a new block before the header goes, and its place: just before the
    /// header, which it then runs into, unless the block laid out there is of the loop and runs
    /// into the header itself.
    fn new_place(&self, at: usize, outside: &[B]) -> (usize, u32) {
        let one = &self.loops[at];
        let index = self.func.order.iter().position(|&b| b == one.header).expect("the header is laid out");
        if index > 0 && one.blocks.binary_search(&self.func.order[index - 1]).is_err() {
            return (index, self.pos[one.header] - 1);
        }
        let last = outside.iter().copied().max_by_key(|&p| self.pos[p]).expect("a header that is not the entry is come to from outside");
        let after = self.func.order.iter().position(|&b| b == last).expect("the block is laid out");
        (after + 1, self.pos[last] + 1)
    }

    /// Puts the instructions in the block before the loop's header, making it if need be.
    fn place(&mut self, at: usize, insts: Vec<Inst>) {
        let header = self.loops[at].header;
        if let (Some(block), _) = self.before(at) {
            self.func.blocks[block].insts.extend(insts);
            return;
        }
        let one = &self.loops[at];
        let mut outside: Vec<B> = self.preds[header].iter().copied().filter(|p| one.blocks.binary_search(p).is_err()).collect();
        outside.sort_unstable();
        outside.dedup();
        let (index, place) = self.new_place(at, &outside);
        let block = self.func.blocks.len();
        self.func.blocks.push(Block { insts, term: Term::Jump(header) });
        self.func.order.insert(index, block);
        self.pos.push(place);
        for &p in &outside {
            retarget(&mut self.func.blocks[p].term, header, block);
        }
        self.preds[header].retain(|p| !outside.contains(p));
        self.preds[header].push(block);
        self.preds.push(outside);
        // Every loop round this one has the new block too: all that goes to the header from
        // outside this loop is in it.
        for (n, other) in self.loops.iter_mut().enumerate() {
            if n != at && other.blocks.binary_search(&header).is_ok() {
                other.blocks.push(block);
            }
        }
    }

    /// A register written once, at the place.
    fn fresh(&mut self, class: Class, place: u32) -> V {
        self.writes.push(1);
        self.range.push((place, place));
        self.read.push(0);
        self.func.fresh(class)
    }

    /// A register that holds the number, made before the loop, if there is room for one as far
    /// as the place that reads it.
    fn number(&mut self, number: u32, reader: u32, before: u32, made: &mut HashMap<u32, V>) -> Option<V> {
        let v = match made.get(&number) {
            Some(&v) => v,
            None => self.fresh(Class::I, before),
        };
        if !self.reach(v, reader, 0) {
            return None;
        }
        made.insert(number, v);
        Some(v)
    }

    /// Makes again, before the loop, the numbers and addresses the loop reads that were made
    /// once far from it and are not likely to keep a register that far: the loop reads the
    /// ones made for it, which live no further than it does.
    fn again(&mut self, blocks: &[B], before: u32, inside: &HashMap<V, u32>, reads: &mut HashMap<V, Reads>, moved: &mut Vec<Inst>) {
        let mut wanted: Vec<(u32, V)> = Vec::new();
        for &v in reads.keys() {
            if !inside.contains_key(&v)
                && self.writes[v as usize] == 1
                && let Some(inst) = self.remade.get(&v)
            {
                wanted.push((self.gain(inst, reads), v));
            }
        }
        wanted.sort_unstable_by_key(|&(gain, v)| (std::cmp::Reverse(gain), v));
        let mut renamed: HashMap<V, V> = HashMap::new();
        for (gain, v) in wanted {
            if gain == 0 || !self.crowded(v) {
                continue;
            }
            let read = reads[&v];
            let fresh = self.fresh(self.func.classes[v as usize], before);
            if !self.reach(fresh, read.last, if gain > 1 { 0 } else { SPARE }) {
                continue;
            }
            let inst = remade(&self.remade[&v], fresh).expect("what is made of nothing");
            self.remade.insert(fresh, inst.clone());
            moved.push(inst);
            reads.insert(fresh, read);
            renamed.insert(v, fresh);
        }
        if renamed.is_empty() {
            return;
        }
        for &b in blocks {
            let block = &mut self.func.blocks[b];
            let mut rename = |v: &mut V| {
                if let Some(&to) = renamed.get(v) {
                    self.read[*v as usize] -= 1;
                    self.read[to as usize] += 1;
                    *v = to;
                }
            };
            for inst in &mut block.insts {
                inst.each_mut(&mut rename);
            }
            if let Term::Br(_, a, b, ..) = &mut block.term {
                rename(a);
                if let Rhs::V(b) = b {
                    rename(b);
                }
            }
        }
        self.left.extend(renamed.into_keys());
    }

    fn work(&mut self, at: usize) {
        let mut blocks = self.loops[at].blocks.clone();
        blocks.sort_by_key(|&b| self.pos[b]);
        let (_, before) = self.before(at);
        // The numbers too wide for the instructions that carry them.
        let mut made: HashMap<u32, V> = HashMap::new();
        for &b in &blocks {
            for i in 0..self.func.blocks[b].insts.len() {
                let number = match self.func.blocks[b].insts[i] {
                    Inst::Bin(op, _, _, Rhs::Imm(number)) if !matches!(op, Op::Shl | Op::Lshr | Op::Ashr) => {
                        (!(self.takes)(Some(op), wide(number))).then_some(number)
                    }
                    Inst::Cmp(_, _, _, Rhs::Imm(number)) => (!(self.takes)(None, wide(number))).then_some(number),
                    _ => None,
                };
                if let Some(number) = number
                    && let Some(v) = self.number(number, self.pos[b], before, &mut made)
                    && let Inst::Bin(_, _, _, rhs) | Inst::Cmp(_, _, _, rhs) = &mut self.func.blocks[b].insts[i]
                {
                    *rhs = Rhs::V(v);
                }
            }
            if let Term::Br(_, _, Rhs::Imm(number), ..) = self.func.blocks[b].term
                && !(self.takes)(None, wide(number))
                && let Some(v) = self.number(number, self.pos[b], before, &mut made)
                && let Term::Br(_, _, rhs, ..) = &mut self.func.blocks[b].term
            {
                *rhs = Rhs::V(v);
            }
        }
        let mut numbers: Vec<(V, u32)> = made.into_iter().map(|(number, v)| (v, number)).collect();
        numbers.sort_unstable();
        let mut moved: Vec<Inst> = numbers
            .into_iter()
            .map(|(v, number)| if self.word == 64 { Inst::Const64(v, wide(number) as u64) } else { Inst::Const(v, number) })
            .collect();

        // How many instructions of the loop write each register, and how the loop reads each.
        let mut inside: HashMap<V, u32> = HashMap::new();
        let mut reads: HashMap<V, Reads> = HashMap::new();
        for &b in &blocks {
            let block = &self.func.blocks[b];
            for inst in &block.insts {
                inst.regs(&mut |_| {}, &mut |v| *inside.entry(v).or_default() += 1);
                note_reads(inst, &mut reads);
                inst.regs(&mut |v| reads.entry(v).or_default().last = self.pos[b], &mut |_| {});
            }
            term_reads(&block.term, &mut |v| reads.entry(v).or_default().last = self.pos[b]);
            match &block.term {
                Term::Br(_, a, b, ..) => {
                    reads.entry(*a).or_default().real = true;
                    if let Rhs::V(b) = b {
                        reads.entry(*b).or_default().ops |= COMPARE;
                    }
                }
                term => term_reads(term, &mut |v| reads.entry(v).or_default().copy = true),
            }
        }
        self.again(&blocks, before, &inside, &mut reads, &mut moved);
        let mut taken: HashSet<(B, usize)> = HashSet::new();
        // First what takes several instructions to make, then the rest with some room left over
        // for what the blocks themselves need.
        for (least, spare) in [(2, 0), (1, SPARE)] {
            let mut changed = true;
            while changed {
                changed = false;
                for &b in &blocks {
                    for i in 0..self.func.blocks[b].insts.len() {
                        let inst = &self.func.blocks[b].insts[i];
                        if taken.contains(&(b, i)) || !movable(inst) {
                            continue;
                        }
                        let (mut steady, mut defs) = (true, Vec::new());
                        inst.regs(&mut |v| steady &= !inside.contains_key(&v), &mut |v| defs.push(v));
                        steady &= defs.iter().all(|&d| self.writes[d as usize] == 1);
                        if !steady || self.gain(inst, &reads) < least {
                            continue;
                        }
                        if !defs.iter().all(|&d| self.reach(d, before, spare)) {
                            continue;
                        }
                        for d in defs {
                            inside.remove(&d);
                        }
                        moved.push(self.func.blocks[b].insts[i].clone());
                        taken.insert((b, i));
                        changed = true;
                    }
                }
            }
        }
        if moved.is_empty() {
            return;
        }
        for &b in &blocks {
            let mut i = 0;
            self.func.blocks[b].insts.retain(|_| {
                i += 1;
                !taken.contains(&(b, i - 1))
            });
        }
        self.place(at, moved);
    }
}

/// Moves what every pass of a loop makes the same to the block before the loop.
///
/// `word` is the machine's, 32 or 64. `room` is how many registers of integers, and of floating
/// point, may live from block to block where a value is moved to: each where the blocks call
/// nothing, and where they call. `takes` says whether an instruction of an operation, or a
/// comparison where there is none, carries the number itself at no cost.
pub(crate) fn hoist(func: &mut Func, word: u32, room: [[u32; 2]; 2], takes: impl Fn(Option<Op>, i64) -> bool) {
    let Some(&entry) = func.order.first() else { return };
    let mut pos = vec![u32::MAX; func.blocks.len()];
    for (n, &b) in func.order.iter().enumerate() {
        pos[b] = 2 * n as u32 + 1;
    }
    // The blocks a path from the entry comes to, and for each the ones that go to it.
    let mut preds: Vec<Vec<B>> = vec![Vec::new(); func.blocks.len()];
    let mut reached = vec![false; func.blocks.len()];
    let mut stack = vec![entry];
    reached[entry] = true;
    while let Some(b) = stack.pop() {
        if pos[b] == u32::MAX {
            return;
        }
        for to in func.blocks[b].term.targets() {
            preds[to].push(b);
            if !reached[to] {
                reached[to] = true;
                stack.push(to);
            }
        }
    }
    let loops = loops(func, entry, &preds);
    if loops.is_empty() {
        return;
    }
    let places = 2 * func.order.len() + 2;
    let mut calls = vec![0u32; places + 1];
    for (n, &b) in func.order.iter().enumerate() {
        calls[2 * n + 2] = u32::from(func.blocks[b].insts.iter().any(|inst| matches!(inst, Inst::Call { .. } | Inst::Asm { .. })));
    }
    for q in 1..=places {
        calls[q] += calls[q - 1];
    }
    let range = ranges(func, &pos);
    let mut ending: Vec<Vec<V>> = vec![Vec::new(); places];
    for (v, &(first, last)) in range.iter().enumerate() {
        if first < last {
            ending[last as usize].push(v as V);
        }
    }
    let writes = crate::lir::writes(func);
    let mut read = vec![0u32; func.classes.len()];
    let mut remade: HashMap<V, Inst> = HashMap::new();
    for block in &func.blocks {
        for inst in &block.insts {
            inst.regs(&mut |v| read[v as usize] += 1, &mut |d| {
                if writes[d as usize] == 1 && self::remade(inst, d).is_some() {
                    remade.insert(d, inst.clone());
                }
            });
        }
        term_reads(&block.term, &mut |v| read[v as usize] += 1);
    }
    let (crowded, left) = (HashMap::new(), HashSet::new());
    let mut pass = Pass { func, word, room, takes, writes, preds, pos, calls, read, remade, crowded, left, range, ending, loops };
    for at in 0..pass.loops.len() {
        pass.work(at);
    }
    // What no loop reads any more, and nothing else did, is not made.
    let Pass { func, read, left, .. } = pass;
    for block in &mut func.blocks {
        block.insts.retain(|inst| {
            let mut kept = true;
            inst.regs(&mut |_| {}, &mut |d| kept = !(left.contains(&d) && read[d as usize] == 0));
            kept
        });
    }
}
