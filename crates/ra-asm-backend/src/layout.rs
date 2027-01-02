//! The shape and the order of a function's blocks, so that a pass of a loop takes as few
//! branches as it can and no block only jumps.
//!
//! A target writes the blocks in the order of [`Func::order`] and a jump to the block that comes
//! next is no instruction, so what is paid for is each jump that does not fall through: a block
//! that ends in a jump to another place, and a branch neither of whose ways is the next block,
//! which is a branch and a jump. [`lay_out`] first gives the blocks fewer ends ([`tidy`] and
//! [`sink`]) and then puts them in the order that lets the most fall through ([`place`]).
//!
//! Nothing here is measured: how often a block runs is guessed from the loops it is in, and
//! which way a branch goes from where its ways lead. A way back to the top of a loop is taken,
//! a way out of the loop is not, and neither is a way to a block that stops the program or one
//! that returns.
//!
//! A block that ends as [`Term::Unreachable`] has no instruction at its end and so runs into
//! the block written after it, unless the last thing it does is trap. A program that gets
//! there is wrong already, yet it keeps going where it went before: such a block counts as
//! going to the one after it, and the two stay together in the order.

use crate::lir::{B, Cond, Func, Inst, Rhs, Term, V};

/// How many times the blocks are tidied and the moves sunk before the order is made: each
/// round may open the way for another.
const ROUNDS: usize = 6;

/// How many times more often a block inside a loop is taken to run than one around the loop.
const TRIPS: f64 = 8.0;

/// The deepest loop the guess of how often a block runs still tells apart.
const DEEPEST: u32 = 12;

/// Gives the function fewer and longer blocks, and the order in which the fewest jumps are
/// taken. The entry stays block 0 and first; a block nothing reaches is emptied and left out.
pub(crate) fn lay_out(func: &mut Func) {
    if func.order.is_empty() {
        return;
    }
    tidy(func);
    for _ in 0..ROUNDS {
        if !sink(func) {
            break;
        }
        tidy(func);
    }
    place(func);
}

fn targets(term: &Term) -> [Option<B>; 2] {
    match *term {
        Term::Jump(to) => [Some(to), None],
        Term::Br(.., then, otherwise) => [Some(then), Some(otherwise)],
        _ => [None, None],
    }
}

/// Whether the block has no end of its own and does not stop the program either: what is
/// written after it is what runs next.
fn runs_on(func: &Func, block: B) -> bool {
    let block = &func.blocks[block];
    block.term == Term::Unreachable && block.insts.last() != Some(&Inst::Trap)
}

/// For each block with no end of its own, the block it runs into.
fn falls(func: &Func) -> Vec<Option<B>> {
    let mut falls = vec![None; func.blocks.len()];
    for pair in func.order.windows(2) {
        if runs_on(func, pair[0]) {
            falls[pair[0]] = Some(pair[1]);
        }
    }
    falls
}

/// Where each block may go: the targets of its end, and the block it runs into.
fn successors(func: &Func) -> Vec<Vec<B>> {
    let falls = falls(func);
    let mut succs = vec![Vec::new(); func.blocks.len()];
    for &block in &func.order {
        let [a, b] = targets(&func.blocks[block].term);
        succs[block].extend(a);
        succs[block].extend(b.filter(|b| Some(*b) != a));
        succs[block].extend(falls[block]);
    }
    succs
}

/// Folds a branch whose two ways are one, sends what goes to a block that only jumps to where
/// that block goes, leaves out the blocks nothing reaches, and joins a block to the only block
/// that comes to it, where that one ends in a jump. Repeats until nothing changes.
fn tidy(func: &mut Func) {
    let count = func.blocks.len();
    let entry = func.order[0];
    loop {
        let mut changed = false;
        // A block with nothing in it but a jump is passed through. A ring of such blocks is a
        // loop that does nothing for ever, and stays.
        let through = |func: &Func, mut to: B| {
            let first = to;
            for _ in 0..count {
                let block = &func.blocks[to];
                match block.term {
                    Term::Jump(next) if block.insts.is_empty() && next != to => to = next,
                    _ => return to,
                }
            }
            first
        };
        for n in 0..func.order.len() {
            let block = func.order[n];
            let mut term = func.blocks[block].term.clone();
            match &mut term {
                Term::Jump(to) => *to = through(func, *to),
                Term::Br(.., then, otherwise) => {
                    *then = through(func, *then);
                    *otherwise = through(func, *otherwise);
                }
                _ => {}
            }
            if let Term::Br(.., then, otherwise) = term
                && then == otherwise
            {
                term = Term::Jump(then);
            }
            if term != func.blocks[block].term {
                func.blocks[block].term = term;
                changed = true;
            }
        }

        // What the entry reaches.
        let succs = successors(func);
        let mut reached = vec![false; count];
        let mut stack = vec![entry];
        reached[entry] = true;
        while let Some(block) = stack.pop() {
            for &to in &succs[block] {
                if !reached[to] {
                    reached[to] = true;
                    stack.push(to);
                }
            }
        }
        let mut comers = vec![0u32; count];
        for &block in func.order.iter().filter(|&&block| reached[block]) {
            for &to in &succs[block] {
                comers[to] += 1;
            }
        }

        // A block joins the one before it where no other comes to it. One that runs into the
        // block after it stays where it is, so that it runs into the same block as before.
        let mut gone = vec![false; count];
        for n in 0..func.order.len() {
            let block = func.order[n];
            if !reached[block] || gone[block] {
                continue;
            }
            while let Term::Jump(to) = func.blocks[block].term
                && to != block
                && to != entry
                && comers[to] == 1
                && !runs_on(func, to)
            {
                let joined = std::mem::take(&mut func.blocks[to].insts);
                func.blocks[block].insts.extend(joined);
                func.blocks[block].term = std::mem::replace(&mut func.blocks[to].term, Term::Unreachable);
                gone[to] = true;
                changed = true;
            }
        }
        for block in 0..count {
            if !reached[block] && (!func.blocks[block].insts.is_empty() || func.blocks[block].term != Term::Unreachable) {
                func.blocks[block].insts.clear();
                func.blocks[block].term = Term::Unreachable;
            }
        }
        let before = func.order.len();
        func.order.retain(|&block| reached[block] && !gone[block]);
        changed |= func.order.len() != before;
        if !changed {
            return;
        }
    }
}

/// A set of registers, or of blocks.
#[derive(Clone, PartialEq)]
struct Set(Vec<u64>);

impl Set {
    fn new(count: usize) -> Set {
        Set(vec![0; count.div_ceil(64)])
    }

    fn has(&self, n: usize) -> bool {
        self.0[n / 64] >> (n % 64) & 1 != 0
    }

    fn insert(&mut self, n: usize) {
        self.0[n / 64] |= 1 << (n % 64);
    }
}

fn term_reads(term: &Term, read: &mut impl FnMut(V)) {
    match term {
        Term::Br(_, a, b, ..) => {
            read(*a);
            if let Rhs::V(b) = b {
                read(*b);
            }
        }
        Term::Ret(Some(value)) => value.each(read),
        _ => {}
    }
}

/// The registers whose values are read after each block starts, before they are written.
fn live_in(func: &Func, succs: &[Vec<B>]) -> Vec<Set> {
    let (blocks, regs) = (func.blocks.len(), func.classes.len());
    // What each block reads before it writes it, and what it writes.
    let (mut reads, mut writes) = (vec![Set::new(regs); blocks], vec![Set::new(regs); blocks]);
    for &block in &func.order {
        let (read, written) = (&mut reads[block], &mut writes[block]);
        for inst in &func.blocks[block].insts {
            // Every register an instruction reads is noted before any it writes: `regs` may
            // name them in either order.
            inst.regs(
                &mut |v| {
                    if !written.has(v as usize) {
                        read.insert(v as usize);
                    }
                },
                &mut |_| {},
            );
            inst.regs(&mut |_| {}, &mut |v| written.insert(v as usize));
        }
        term_reads(&func.blocks[block].term, &mut |v| {
            if !written.has(v as usize) {
                read.insert(v as usize);
            }
        });
    }
    let mut live = reads.clone();
    loop {
        let mut changed = false;
        for &block in func.order.iter().rev() {
            for &to in &succs[block] {
                if to == block {
                    continue;
                }
                let (from, into) = if to < block {
                    let (low, high) = live.split_at_mut(block);
                    (&low[to], &mut high[0])
                } else {
                    let (low, high) = live.split_at_mut(to);
                    (&high[0], &mut low[block])
                };
                for (word, (theirs, written)) in into.0.iter_mut().zip(from.0.iter().zip(&writes[block].0)) {
                    let more = *word | theirs & !written;
                    changed |= more != *word;
                    *word = more;
                }
            }
        }
        if !changed {
            return live;
        }
    }
}

/// What the guesses are made from: which block is before which on every way from the entry,
/// the loops, and the blocks that stop the program.
struct Shape {
    succs: Vec<Vec<B>>,
    /// The place of each block in the order the entry reaches them, children first; `None`
    /// for a block that is not laid out.
    post: Vec<Option<usize>>,
    /// The nearest block every way to a block goes through.
    idom: Vec<B>,
    /// The blocks of each loop, and the smallest loop each block is in.
    loops: Vec<Set>,
    sizes: Vec<u32>,
    inner: Vec<Option<usize>>,
    depth: Vec<u32>,
}

impl Shape {
    fn of(func: &Func) -> Shape {
        let count = func.blocks.len();
        let entry = func.order[0];
        let succs = successors(func);
        // The blocks in the order a walk from the entry leaves them.
        let mut post = vec![None; count];
        let mut walk = Vec::new();
        let mut seen = vec![false; count];
        let mut stack = vec![(entry, 0)];
        seen[entry] = true;
        while let Some((block, n)) = stack.pop() {
            if let Some(&to) = succs[block].get(n) {
                stack.push((block, n + 1));
                if !seen[to] {
                    seen[to] = true;
                    stack.push((to, 0));
                }
            } else {
                post[block] = Some(walk.len());
                walk.push(block);
            }
        }
        let mut preds = vec![Vec::new(); count];
        for &block in &walk {
            for &to in &succs[block] {
                preds[to].push(block);
            }
        }
        // The dominators, by the meeting of the ways into each block until nothing moves.
        let mut idom: Vec<Option<B>> = vec![None; count];
        idom[entry] = Some(entry);
        let meet = |idom: &[Option<B>], mut a: B, mut b: B| {
            while a != b {
                while post[a] < post[b] {
                    a = idom[a].expect("a block that was met has one before it");
                }
                while post[b] < post[a] {
                    b = idom[b].expect("a block that was met has one before it");
                }
            }
            a
        };
        loop {
            let mut changed = false;
            for &block in walk.iter().rev().skip(1) {
                let mut found: Option<B> = None;
                for &pred in &preds[block] {
                    if idom[pred].is_some() {
                        found = Some(found.map_or(pred, |found| meet(&idom, found, pred)));
                    }
                }
                if found.is_some() && idom[block] != found {
                    idom[block] = found;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let idom: Vec<B> = idom.into_iter().map(|block| block.unwrap_or(entry)).collect();
        let mut shape = Shape { succs, post, idom, loops: Vec::new(), sizes: Vec::new(), inner: vec![None; count], depth: vec![0; count] };

        // A loop is what reaches a way back to a block that is before its own start on every
        // way; the ways back to one block make one loop. A ring entered in two places has no
        // such block and is no loop here.
        let mut of_head: Vec<Option<usize>> = vec![None; count];
        for &block in walk.iter().rev() {
            for n in 0..shape.succs[block].len() {
                let head = shape.succs[block][n];
                if !shape.before(head, block) {
                    continue;
                }
                let at = *of_head[head].get_or_insert_with(|| {
                    let mut blocks = Set::new(count);
                    blocks.insert(head);
                    shape.loops.push(blocks);
                    shape.loops.len() - 1
                });
                let mut stack = vec![block];
                while let Some(block) = stack.pop() {
                    if !shape.loops[at].has(block) {
                        shape.loops[at].insert(block);
                        stack.extend(preds[block].iter().copied());
                    }
                }
            }
        }
        shape.sizes = shape.loops.iter().map(|blocks| blocks.0.iter().map(|word| word.count_ones()).sum()).collect();
        for &block in &walk {
            for (at, blocks) in shape.loops.iter().enumerate() {
                if blocks.has(block) {
                    shape.depth[block] += 1;
                    if shape.inner[block].is_none_or(|inner| shape.sizes[at] < shape.sizes[inner]) {
                        shape.inner[block] = Some(at);
                    }
                }
            }
        }
        shape
    }

    /// Whether every way from the entry to `block` goes through `first`.
    fn before(&self, first: B, mut block: B) -> bool {
        let Some(place) = self.post[first] else { return false };
        while self.post[block].is_some_and(|at| at < place) {
            block = self.idom[block];
        }
        block == first
    }

    /// Whether the block stops the program: it traps, or has no end.
    fn stops(func: &Func, block: B) -> bool {
        let block = &func.blocks[block];
        block.term == Term::Unreachable || block.insts.contains(&Inst::Trap)
    }

    /// How often the block is taken to run.
    fn weight(&self, func: &Func, block: B) -> f64 {
        let weight = TRIPS.powi(self.depth[block].min(DEEPEST) as i32);
        if Shape::stops(func, block) { weight / 64.0 } else { weight }
    }

    /// Of the two ways of a branch at the end of `block`, the one taken more often, where
    /// there is a guess.
    fn likely(&self, func: &Func, block: B) -> Option<B> {
        let Term::Br(.., then, otherwise) = func.blocks[block].term else { return None };
        let pick = |test: &dyn Fn(B) -> bool, wanted: bool| match (test(then), test(otherwise)) {
            (true, false) => Some(if wanted { then } else { otherwise }),
            (false, true) => Some(if wanted { otherwise } else { then }),
            _ => None,
        };
        // The way back to the top of a loop, straight or through a block of moves.
        let back = |to: B| {
            self.before(to, block)
                || matches!(func.blocks[to].term, Term::Jump(head) if self.before(head, block) && self.inner[to].is_some())
        };
        // The way out of the smallest loop the block is in.
        let leaves = |to: B| self.inner[block].is_some_and(|inner| !self.loops[inner].has(to));
        pick(&leaves, false)
            .or_else(|| pick(&back, true))
            .or_else(|| pick(&|to| Shape::stops(func, to), false))
            .or_else(|| pick(&|to| matches!(func.blocks[to].term, Term::Ret(_)), false))
    }
}

/// An instruction that only makes a value: it may run where the value is not wanted.
fn only_makes(inst: &Inst) -> bool {
    matches!(
        inst,
        Inst::Const(..) | Inst::Const64(..) | Inst::FConst(..) | Inst::DConst(..) | Inst::Addr(..) | Inst::Frame(..) | Inst::Copy(..)
    )
}

/// Puts the moves of the likely way of a branch before the branch, where the other way reads
/// none of what they write: the block that held them then only jumps, and [`tidy`] takes it
/// out. This is the way back of a loop whose registers change at its end: the test becomes the
/// one branch of a pass. The other way runs the moves for nothing, which is why it is done
/// for the way taken more often, and without a guess only for a single move that saves a jump.
fn sink(func: &mut Func) -> bool {
    let shape = Shape::of(func);
    let live = live_in(func, &shape.succs);
    let mut comers = vec![0u32; func.blocks.len()];
    for &block in &func.order {
        for &to in &shape.succs[block] {
            comers[to] += 1;
        }
    }
    // The results of comparisons: a target may fold one into the branch that reads it, which a
    // branch that read a copy of it would keep it from.
    let mut flags = Set::new(func.classes.len());
    for inst in func.order.iter().flat_map(|&block| &func.blocks[block].insts) {
        if let Inst::Cmp(_, made, ..) | Inst::FCmp { dst: made, .. } = *inst {
            flags.insert(made as usize);
        }
    }
    let mut jumpers = vec![0u32; func.blocks.len()];
    for &block in &func.order {
        if let Term::Jump(to) = func.blocks[block].term {
            jumpers[to] += 1;
        }
    }
    let mut changed = false;
    for n in 0..func.order.len() {
        let block = func.order[n];
        let Term::Br(_, a, b, then, otherwise) = func.blocks[block].term else { continue };
        // The likelier way. Where there is no guess, a way that is one move, and that jumps to
        // a block another block jumps to as well: only one of the two can be written before
        // that block, so a jump is saved, and the other way pays no more than the one move.
        let guess = shape.likely(func, block);
        let fits = |way: B| {
            let (moved, other) = (&func.blocks[way], if way == then { otherwise } else { then });
            if guess.is_some_and(|likely| likely != way)
                || (guess.is_none() && (moved.insts.len() != 1 || !matches!(moved.term, Term::Jump(to) if jumpers[to] > 1)))
                || way == block
                || way == func.order[0]
                || comers[way] != 1
                || moved.insts.is_empty()
                || !matches!(moved.term, Term::Jump(_))
                || !moved.insts.iter().all(only_makes)
            {
                return false;
            }
            // The other way must read nothing the moves write, and neither may the branch.
            let mut clear = true;
            for inst in &moved.insts {
                inst.regs(&mut |_| {}, &mut |v| clear &= !live[other].has(v as usize) && v != a && b != Rhs::V(v));
            }
            clear
        };
        let Some(likely) = [then, otherwise].into_iter().find(|&way| fits(way)) else { continue };
        // The emptied block is read as it was by nothing after this: it has the one comer, and
        // what is live where the other blocks start does not change.
        let insts = std::mem::take(&mut func.blocks[likely].insts);
        // Where the branch compares a register that one of the moves has just copied, it reads
        // the copy: the register copied from may then end at the move, and the two be one.
        let mut copies: Vec<(V, V)> = Vec::new();
        for inst in &insts {
            inst.regs(&mut |_| {}, &mut |v| copies.retain(|&(from, to)| from != v && to != v));
            if let Inst::Copy(to, from) = *inst
                && to != from
                && !flags.has(from as usize)
            {
                copies.push((from, to));
            }
        }
        if let Term::Br(_, a, b, ..) = &mut func.blocks[block].term {
            for &(from, to) in copies.iter().rev() {
                if *a == from {
                    *a = to;
                }
                if *b == Rhs::V(from) {
                    *b = Rhs::V(to);
                }
            }
        }
        func.blocks[block].insts.extend(insts);
        changed = true;
    }
    changed
}

fn opposite(cond: Cond) -> Cond {
    match cond {
        Cond::Eq => Cond::Ne,
        Cond::Ne => Cond::Eq,
        Cond::Slt => Cond::Sge,
        Cond::Sge => Cond::Slt,
        Cond::Sle => Cond::Sgt,
        Cond::Sgt => Cond::Sle,
        Cond::Ult => Cond::Uge,
        Cond::Uge => Cond::Ult,
        Cond::Ule => Cond::Ugt,
        Cond::Ugt => Cond::Ule,
    }
}

/// Orders the blocks, in two steps.
///
/// The first writes each block after the blocks that come to it, but for the ways back of the
/// loops, and a loop whole before what comes after it: a value is then made above where it is
/// read, which is what the allocator's intervals are shortest with. After a block comes the
/// block it goes to, where that one waits for no other; after a branch the likelier of its
/// ways. Where none can follow, the next is the earliest block that waits for nothing, of those
/// in the most loops the last one is in.
///
/// The second turns each loop round where that saves more than it costs: a loop that tests at
/// its top and jumps back from its bottom starts with what was below the test and ends with
/// the test, one branch a pass and a jump in, once, to reach it.
fn place(func: &mut Func) {
    let count = func.blocks.len();
    let entry = func.order[0];
    let shape = Shape::of(func);
    let falls = falls(func);
    let mut was = vec![usize::MAX; count];
    for (n, &block) in func.order.iter().enumerate() {
        was[block] = n;
    }
    // A block another runs into is written with that one and never chosen for itself.
    let mut held = vec![false; count];
    for &to in falls.iter().flatten() {
        held[to] = true;
    }

    // How many blocks each block waits for: the ones that come to it other than by a way back,
    // and every block of a loop it is reached out of.
    let forward = |from: B, to: B| shape.post[from] > shape.post[to];
    let mut waits = vec![0u32; count];
    let mut leavers: Vec<Vec<B>> = vec![Vec::new(); shape.loops.len()];
    for &from in &func.order {
        for &to in shape.succs[from].iter().filter(|&&to| forward(from, to)) {
            waits[to] += 1;
            for (at, blocks) in shape.loops.iter().enumerate() {
                if blocks.has(from) && !blocks.has(to) && !leavers[at].contains(&to) {
                    leavers[at].push(to);
                    waits[to] += 1;
                }
            }
        }
    }
    let mut left = shape.sizes.clone();
    let mut placed = vec![false; count];
    let mut order = Vec::with_capacity(func.order.len());
    let mut chosen = Some(entry);
    while let Some(first) = chosen {
        let mut last = first;
        loop {
            placed[last] = true;
            order.push(last);
            for &to in shape.succs[last].iter().filter(|&&to| forward(last, to)) {
                waits[to] -= 1;
            }
            for (at, blocks) in shape.loops.iter().enumerate() {
                if blocks.has(last) {
                    left[at] -= 1;
                    if left[at] == 0 {
                        for &to in &leavers[at] {
                            waits[to] -= 1;
                        }
                    }
                }
            }
            match falls[last] {
                Some(to) if !placed[to] => last = to,
                _ => break,
            }
        }
        let ready = |block: B| !placed[block] && !held[block] && waits[block] == 0;
        chosen = match func.blocks[last].term {
            Term::Jump(to) => Some(to).filter(|&to| ready(to)),
            Term::Br(.., then, otherwise) => {
                let likely = shape.likely(func, last);
                let key = |to: B| (likely.is_some_and(|likely| likely != to), was[to] != was[last] + 1);
                [then, otherwise].into_iter().filter(|&to| ready(to)).min_by_key(|&to| key(to))
            }
            _ => None,
        };
        if chosen.is_none() {
            let shared = |block: B| shape.loops.iter().filter(|blocks| blocks.has(last) && blocks.has(block)).count();
            chosen = func
                .order
                .iter()
                .copied()
                .filter(|&block| ready(block))
                .min_by_key(|&block| (std::cmp::Reverse(shared(block)), was[block]));
        }
        // Blocks that wait for each other, as a ring entered in two places has them: the
        // earliest goes first.
        if chosen.is_none() {
            chosen = func.order.iter().copied().find(|&block| !placed[block] && !held[block]);
        }
    }
    debug_assert_eq!(order.len(), func.order.len());
    debug_assert_eq!(order[0], entry);

    // What a block saves where the block after it is one it goes to. A jump saves itself every
    // time; a branch saves the jump it would need for its other way, and either way will do.
    let saves: Vec<f64> = (0..count)
        .map(|block| match func.blocks[block].term {
            Term::Jump(_) => shape.weight(func, block),
            Term::Br(..) => shape.weight(func, block) * if shape.likely(func, block).is_some() { 0.125 } else { 0.5 },
            _ => 0.0,
        })
        .collect();
    let seam = |from: B, to: Option<B>| if to.is_some() && targets(&func.blocks[from].term).contains(&to) { saves[from] } else { 0.0 };
    let mut loops: Vec<usize> = (0..shape.loops.len()).collect();
    loops.sort_by_key(|&at| shape.sizes[at]);
    for at in loops {
        let blocks = &shape.loops[at];
        let Some(low) = order.iter().position(|&block| blocks.has(block)) else { continue };
        let high = low + shape.sizes[at] as usize - 1;
        // Only a loop that is in one piece, and that no block with no end runs into or out of.
        if low == 0 || high >= order.len() || !order[low..=high].iter().all(|&block| blocks.has(block)) {
            continue;
        }
        let (before, top, bottom, after) = (order[low - 1], order[low], order[high], order.get(high + 1).copied());
        if falls[before].is_some() || falls[bottom].is_some() {
            continue;
        }
        let now = seam(before, Some(top)) + seam(bottom, after);
        let mut best: Option<(f64, usize)> = None;
        for cut in low..high {
            let (above, below) = (order[cut], order[cut + 1]);
            // Not between a block and the one it runs into, and not inside a smaller loop.
            let inside = |(other, blocks): (usize, &Set)| {
                other != at && shape.sizes[other] < shape.sizes[at] && blocks.has(above) && blocks.has(below)
            };
            if falls[above].is_some() || shape.loops.iter().enumerate().any(inside) {
                continue;
            }
            let gain = seam(bottom, Some(top)) + seam(before, Some(below)) + seam(above, after) - seam(above, Some(below)) - now;
            if gain > best.map_or(1e-9, |(best, _)| best) {
                best = Some((gain, cut));
            }
        }
        if let Some((_, cut)) = best {
            order[low..=high].rotate_left(cut + 1 - low);
        }
    }
    func.order = order;

    // A branch neither of whose ways comes next is a branch and a jump: the branch goes the
    // likelier way, so that the jump is run less often.
    for n in 0..func.order.len() {
        let block = func.order[n];
        let after = func.order.get(n + 1).copied();
        let Some(likely) = shape.likely(func, block) else { continue };
        if let Term::Br(cond, _, _, then, otherwise) = &mut func.blocks[block].term
            && Some(*then) != after
            && Some(*otherwise) != after
            && *otherwise == likely
        {
            *cond = opposite(*cond);
            std::mem::swap(then, otherwise);
        }
    }
}
