//! Which `alloca`s of a function may have the same place in its frame: those that
//! `llvm.lifetime.start` and `llvm.lifetime.end` say never hold something at the same time.
//!
//! A function with others in line in it has the variables of each, often hundreds, of which few
//! are there at once.

use std::collections::HashMap;

use crate::ir::{Const, Function, InstKind, Value};

/// A set of the function's `alloca`s, by their numbers here.
type Set = Vec<u64>;

fn has(set: &Set, n: usize) -> bool {
    set[n / 64] >> (n % 64) & 1 != 0
}

/// What an instruction says of an `alloca`: that it starts to hold something, or that it ends to.
fn marks(kind: &InstKind) -> Option<(&Value, bool)> {
    let InstKind::Call { callee: Value::Const(Const::Global(name)), args, .. } = kind else { return None };
    let starts = name.starts_with("llvm.lifetime.start");
    (starts || name.starts_with("llvm.lifetime.end")).then(|| args.last().map(|(_, value, _)| (value, starts)))?
}

/// The place of each `alloca`, by its local: a number the `alloca`s that share one have alike.
pub(crate) fn places(function: &Function) -> HashMap<u32, u32> {
    let mut allocas: Vec<u32> = Vec::new();
    for inst in function.blocks.iter().flat_map(|block| &block.insts) {
        if let (InstKind::Alloca { .. }, Some(local)) = (&inst.kind, inst.dst) {
            allocas.push(local);
        }
    }
    let alone = || allocas.iter().enumerate().map(|(n, &local)| (local, n as u32)).collect();
    let number: HashMap<u32, usize> = allocas.iter().enumerate().map(|(n, &local)| (local, n)).collect();
    let words = allocas.len().div_ceil(64);
    // One of an address that was worked out may be of any.
    let mut started: Set = vec![0; words];
    for (value, starts) in function.blocks.iter().flat_map(|block| &block.insts).filter_map(|inst| marks(&inst.kind)) {
        let Value::Local(local) = value else { return alone() };
        let Some(&n) = number.get(local) else { return alone() };
        if starts {
            started[n / 64] |= 1 << (n % 64);
        }
    }
    if started.iter().all(|word| *word == 0) {
        return alone();
    }

    // What may hold something where each block starts.
    let step = |live: &mut Set, kind: &InstKind| {
        let (Value::Local(local), starts) = marks(kind)? else { return None };
        let n = number[local];
        if starts {
            live[n / 64] |= 1 << (n % 64);
        } else {
            live[n / 64] &= !(1 << (n % 64));
        }
        starts.then_some(n)
    };
    let count = function.blocks.len();
    let mut live_in: Vec<Set> = vec![vec![0; words]; count];
    let mut waiting: Vec<usize> = (0..count).rev().collect();
    while let Some(b) = waiting.pop() {
        let mut live = live_in[b].clone();
        let mut next: Vec<u32> = Vec::new();
        for inst in &function.blocks[b].insts {
            step(&mut live, &inst.kind);
            match &inst.kind {
                InstKind::Br(to) => next.push(*to),
                InstKind::CondBr { then, otherwise, .. } => next.extend([*then, *otherwise]),
                InstKind::Switch { default, cases, .. } => {
                    next.push(*default);
                    next.extend(cases.iter().map(|(_, to)| *to));
                }
                _ => {}
            }
        }
        for to in next {
            let to = to as usize;
            if live.iter().zip(&live_in[to]).any(|(from, to)| from & !to != 0) {
                live_in[to].iter_mut().zip(&live).for_each(|(to, from)| *to |= from);
                waiting.push(to);
            }
        }
    }
    // Two are against each other if one starts while the other may hold something.
    let mut against: Vec<Set> = vec![vec![0; words]; allocas.len()];
    for (b, block) in function.blocks.iter().enumerate() {
        let mut live = live_in[b].clone();
        for inst in &block.insts {
            if let Some(n) = step(&mut live, &inst.kind) {
                against[n].iter_mut().zip(&live).for_each(|(against, live)| *against |= live);
            }
        }
    }
    let mut members: Vec<Vec<usize>> = Vec::new();
    let mut places = HashMap::new();
    for (n, &local) in allocas.iter().enumerate() {
        // One that nothing starts holds something all along.
        let fits =
            |place: &Vec<usize>| place.iter().all(|&other| has(&started, other) && !has(&against[n], other) && !has(&against[other], n));
        let place = if has(&started, n) { members.iter().position(fits) } else { None };
        let place = place.unwrap_or_else(|| {
            members.push(Vec::new());
            members.len() - 1
        });
        members[place].push(n);
        places.insert(local, place as u32);
    }
    places
}
