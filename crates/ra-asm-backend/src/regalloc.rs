//! Register allocation for any processor: a linear scan over live intervals.
//!
//! The instructions are a target's own; the allocator asks each only which registers it reads
//! and writes. A register of the machine is named by a number the target chooses, and occupies
//! one or more *units*: what two registers share when writing one changes the other (the two
//! singles of a double). A virtual register is given one unit of its class's list.
//!
//! An interval is one range: from the first place the register is written or live to the last
//! it is read or live, by the liveness of the blocks, so a value that lives round a loop lives
//! through all of it. A register of the machine that an instruction names is busy from where it
//! is written to where it is last read, and through a call for the ones the call does not keep;
//! no interval that crosses such a place gets its unit. That is what keeps values across calls
//! in the registers a callee saves, or in the frame.
//!
//! When no unit is free, the interval that ends last goes to a slot of the frame: each
//! instruction that reads it loads it into a register of its own just before, each that writes
//! it stores it just after, and the scan runs again. Those short registers are never spilled,
//! so the scan ends. A value that one instruction makes of nothing (a number, an address) has no
//! slot: it is made again where it is read. In the end, slots whose values are never there at
//! the same time are one.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reg {
    /// A virtual register.
    V(u32),
    /// A register of the machine, by the target's number for it.
    P(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Use,
    Def,
    /// Read and then written.
    UseDef,
    /// Written before the instruction has read all it reads: it shares with none of them.
    Tmp,
}

pub trait MachInst {
    fn regs(&self) -> &[(Reg, Role)];
    fn regs_mut(&mut self) -> &mut [(Reg, Role)];
    /// The units whose values the instruction destroys without naming them.
    fn clobbers(&self) -> u64;
    /// Whether this is a move from its first register to its second.
    fn is_copy(&self) -> bool;
    /// Whether this writes the one register it names with what would be the same wherever in the
    /// function it was written, at no more cost than a load.
    fn is_constant(&self) -> bool {
        false
    }
    /// The slot of the allocator's that this loads from, or else stores to.
    fn slot(&mut self) -> Option<(&mut u32, bool)> {
        None
    }
}

pub trait Machine<I> {
    /// The units a register of the machine occupies, as a mask.
    fn units(&self, phys: u8) -> u64;
    /// The units a virtual register of the class may be given, the preferred first.
    fn candidates(&self, class: u8) -> &[u8];
    /// The instruction that loads a spilled value of the class from its slot, and the one that
    /// stores it.
    fn load(&self, slot: u32, class: u8, to: Reg) -> I;
    fn store(&self, slot: u32, class: u8, from: Reg) -> I;
    /// Whether [`MachInst::slot`] says of each instruction which slot it names, so that slots may
    /// be shared.
    fn names_slots(&self) -> bool {
        false
    }
}

/// A function's instructions in the order they are laid out.
pub struct Code<I> {
    pub blocks: Vec<Vec<I>>,
    /// The blocks each block may go to, by their places in `blocks`.
    pub succs: Vec<Vec<usize>>,
    /// The class of each virtual register.
    pub classes: Vec<u8>,
}

pub struct Alloc {
    /// The unit of each virtual register an instruction names.
    pub units: Vec<Option<u8>>,
    /// The spill slots, each of the class of the value it holds.
    pub slots: Vec<u8>,
    /// The units given to any virtual register.
    pub used: u64,
}

struct Interval {
    v: u32,
    start: u32,
    end: u32,
}

fn bit(set: &[u64], v: u32) -> bool {
    set[v as usize / 64] >> (v % 64) & 1 != 0
}

fn set_bit(set: &mut [u64], v: u32) {
    set[v as usize / 64] |= 1 << (v % 64);
}

/// The intervals of the virtual registers, and for each unit the ranges in which a register of
/// the machine holds it.
#[allow(clippy::type_complexity)]
fn analyse<I: MachInst, M: Machine<I>>(code: &Code<I>, machine: &M) -> (Vec<Interval>, Vec<Vec<(u32, u32)>>) {
    let words = code.classes.len().div_ceil(64).max(1);
    let count = code.blocks.len();
    let (mut generated, mut killed) = (vec![vec![0u64; words]; count], vec![vec![0u64; words]; count]);
    for (b, block) in code.blocks.iter().enumerate() {
        for inst in block {
            for &(reg, role) in inst.regs() {
                if let (Reg::V(v), Role::Use | Role::UseDef) = (reg, role)
                    && !bit(&killed[b], v)
                {
                    set_bit(&mut generated[b], v);
                }
            }
            for &(reg, role) in inst.regs() {
                if let (Reg::V(v), Role::Def | Role::UseDef | Role::Tmp) = (reg, role) {
                    set_bit(&mut killed[b], v);
                }
            }
        }
    }
    let mut live_in = generated.clone();
    let mut live_out = vec![vec![0u64; words]; count];
    let mut changed = true;
    while changed {
        changed = false;
        for b in (0..count).rev() {
            for &succ in &code.succs[b] {
                for w in 0..words {
                    let add = live_in[succ][w] & !live_out[b][w];
                    if add != 0 {
                        live_out[b][w] |= add;
                        changed = true;
                    }
                }
            }
            for w in 0..words {
                live_in[b][w] = generated[b][w] | (live_out[b][w] & !killed[b][w]);
            }
        }
    }

    let mut range: Vec<Option<(u32, u32)>> = vec![None; code.classes.len()];
    let mut touch = |v: u32, at: u32| {
        let entry = &mut range[v as usize];
        *entry = Some(entry.map_or((at, at), |(start, end)| (start.min(at), end.max(at))));
    };
    let mut blocked: Vec<Vec<(u32, u32)>> = vec![Vec::new(); 64];
    let mut block_units = |mask: u64, from: u32, to: u32| {
        for (unit, ranges) in blocked.iter_mut().enumerate() {
            if mask >> unit & 1 != 0 {
                ranges.push((from, to));
            }
        }
    };
    let mut first = 0u32;
    for (b, block) in code.blocks.iter().enumerate() {
        let end = first + block.len() as u32;
        for v in 0..code.classes.len() as u32 {
            if bit(&live_in[b], v) {
                touch(v, 2 * first);
            }
            if bit(&live_out[b], v) {
                touch(v, if end > first { 2 * end - 1 } else { 2 * first });
            }
        }
        let mut live_end: HashMap<u8, u32> = HashMap::new();
        for (n, inst) in block.iter().enumerate().rev() {
            let at = 2 * (first + n as u32);
            block_units(inst.clobbers(), at + 1, at + 1);
            for &(reg, role) in inst.regs() {
                match (reg, role) {
                    (Reg::V(v), Role::Use) => touch(v, at),
                    (Reg::V(v), Role::Def) => touch(v, at + 1),
                    (Reg::V(v), _) => {
                        touch(v, at);
                        touch(v, at + 1);
                    }
                    (Reg::P(p), Role::Def | Role::Tmp) => {
                        let start = if role == Role::Tmp { at } else { at + 1 };
                        let until = live_end.remove(&p).unwrap_or(at + 1);
                        block_units(machine.units(p), start, until);
                    }
                    (Reg::P(_), _) => {}
                }
            }
            for &(reg, role) in inst.regs() {
                if let (Reg::P(p), Role::Use | Role::UseDef) = (reg, role) {
                    live_end.entry(p).or_insert(at);
                }
            }
        }
        for (p, until) in live_end {
            block_units(machine.units(p), 2 * first, until);
        }
        first = end;
    }
    let mut intervals: Vec<Interval> =
        range.iter().enumerate().filter_map(|(v, range)| range.map(|(start, end)| Interval { v: v as u32, start, end })).collect();
    intervals.sort_by_key(|interval| (interval.start, interval.end));
    (intervals, blocked)
}

/// Puts values that are never in the frame at the same time in the same slot, and gives what
/// slots are left.
fn share_slots<I: MachInst>(code: &mut Code<I>, slots: &[u8]) -> Vec<u8> {
    let words = slots.len().div_ceil(64).max(1);
    let count = code.blocks.len();
    let (mut live_in, mut killed) = (vec![vec![0u64; words]; count], vec![vec![0u64; words]; count]);
    for (b, block) in code.blocks.iter_mut().enumerate() {
        for (&mut slot, loads) in block.iter_mut().filter_map(MachInst::slot) {
            if !loads {
                set_bit(&mut killed[b], slot);
            } else if !bit(&killed[b], slot) {
                set_bit(&mut live_in[b], slot);
            }
        }
    }
    let mut live_out = vec![vec![0u64; words]; count];
    let mut changed = true;
    while changed {
        changed = false;
        for b in (0..count).rev() {
            for &succ in &code.succs[b] {
                for w in 0..words {
                    let add = live_in[succ][w] & !live_out[b][w];
                    if add != 0 {
                        live_out[b][w] |= add;
                        live_in[b][w] |= add & !killed[b][w];
                        changed = true;
                    }
                }
            }
        }
    }
    // Which others are there when each is written.
    let mut against = vec![vec![0u64; words]; slots.len()];
    for (b, block) in code.blocks.iter_mut().enumerate() {
        let mut live = live_out[b].clone();
        for (&mut slot, loads) in block.iter_mut().rev().filter_map(MachInst::slot) {
            if loads {
                set_bit(&mut live, slot);
                continue;
            }
            live[slot as usize / 64] &= !(1 << (slot % 64));
            for (w, live) in live.iter().enumerate() {
                against[slot as usize][w] |= live;
            }
        }
    }
    for slot in 0..slots.len() {
        for other in 0..slots.len() {
            if bit(&against[slot], other as u32) {
                set_bit(&mut against[other], slot as u32);
            }
        }
    }
    let mut given: Vec<u32> = Vec::new();
    let mut left: Vec<u8> = Vec::new();
    for (slot, &class) in slots.iter().enumerate() {
        let taken: HashSet<u32> = (0..slot).filter(|&other| bit(&against[slot], other as u32)).map(|other| given[other]).collect();
        let free = (0..left.len() as u32).find(|&at| !taken.contains(&at));
        given.push(free.unwrap_or_else(|| {
            left.push(class);
            left.len() as u32 - 1
        }));
    }
    for (slot, _) in code.blocks.iter_mut().flatten().filter_map(MachInst::slot) {
        *slot = given[*slot as usize];
    }
    left
}

/// Gives every virtual register a unit, rewriting the instructions round the values that go to
/// the frame.
pub fn allocate<I: MachInst + Clone, M: Machine<I>>(code: &mut Code<I>, machine: &M) -> Result<Alloc, String> {
    let mut slots: Vec<u8> = Vec::new();
    let mut short: HashSet<u32> = HashSet::new();
    for _ in 0..64 {
        let (intervals, blocked) = analyse(code, machine);
        let mut hints: Vec<Option<Reg>> = vec![None; code.classes.len()];
        for inst in code.blocks.iter().flatten().filter(|inst| inst.is_copy()) {
            match (inst.regs()[0].0, inst.regs()[1].0) {
                (Reg::V(a), Reg::V(b)) => {
                    hints[a as usize].get_or_insert(Reg::V(b));
                    hints[b as usize].get_or_insert(Reg::V(a));
                }
                (Reg::V(v), phys @ Reg::P(_)) | (phys @ Reg::P(_), Reg::V(v)) => hints[v as usize] = Some(phys),
                _ => {}
            }
        }
        // The intervals one instruction long: sending one to the frame would free nothing.
        let mut tiny = vec![false; code.classes.len()];
        for interval in &intervals {
            tiny[interval.v as usize] = interval.end - interval.start <= 1;
        }
        let mut units: Vec<Option<u8>> = vec![None; code.classes.len()];
        let mut used = 0u64;
        let mut spilled: HashSet<u32> = HashSet::new();
        // The intervals that hold a unit where the scan is: their ends, registers and units.
        let mut active: Vec<(u32, u32, u8)> = Vec::new();
        for cur in &intervals {
            active.retain(|&(end, ..)| end >= cur.start);
            let candidates = machine.candidates(code.classes[cur.v as usize]);
            let busy = |unit: u8| blocked[unit as usize].iter().any(|&(from, to)| from <= cur.end && cur.start <= to);
            let free = |unit: u8| !active.iter().any(|&(_, _, held)| held == unit) && !busy(unit);
            let wanted = match hints[cur.v as usize] {
                Some(Reg::P(p)) => Some(machine.units(p).trailing_zeros() as u8),
                Some(Reg::V(other)) => units[other as usize],
                None => None,
            };
            let unspillable = |interval: &Interval| short.contains(&interval.v) || interval.end - interval.start <= 1;
            let chosen = wanted
                .filter(|unit| candidates.contains(unit) && free(*unit))
                .or_else(|| candidates.iter().copied().find(|&unit| free(unit)));
            if let Some(unit) = chosen {
                units[cur.v as usize] = Some(unit);
                used |= 1 << unit;
                active.push((cur.end, cur.v, unit));
                continue;
            }
            // The active interval that ends last, of those whose unit this one could take.
            let victim = active
                .iter()
                .enumerate()
                .filter(|&(_, &(_, v, unit))| candidates.contains(&unit) && !busy(unit) && !short.contains(&v) && !tiny[v as usize])
                .max_by_key(|&(_, &(end, ..))| end)
                .map(|(at, &entry)| (at, entry));
            match victim {
                Some((at, (end, v, unit))) if end > cur.end || unspillable(cur) => {
                    spilled.insert(v);
                    units[v as usize] = None;
                    units[cur.v as usize] = Some(unit);
                    active[at] = (cur.end, cur.v, unit);
                }
                _ if !unspillable(cur) => {
                    spilled.insert(cur.v);
                }
                _ => return Err("the instruction needs more registers than the machine has".to_owned()),
            }
        }
        if spilled.is_empty() {
            if machine.names_slots() && !slots.is_empty() {
                slots = share_slots(code, &slots);
            }
            return Ok(Alloc { units, slots, used });
        }
        // What one instruction makes of nothing is made again where it is read.
        let mut writes: HashMap<u32, (u32, Option<I>)> = HashMap::new();
        for inst in code.blocks.iter().flatten() {
            for &(reg, role) in inst.regs() {
                if let Reg::V(v) = reg
                    && role != Role::Use
                    && spilled.contains(&v)
                {
                    let entry = writes.entry(v).or_insert((0, None));
                    *entry = (entry.0 + 1, inst.is_constant().then(|| inst.clone()));
                }
            }
        }
        let constants: HashMap<u32, I> =
            writes.into_iter().filter_map(|(v, (count, inst))| inst.filter(|_| count == 1).map(|inst| (v, inst))).collect();
        spilled.retain(|v| !constants.contains_key(v));
        let constant = |reg: Reg, to: Reg| {
            let Reg::V(v) = reg else { return None };
            let mut inst = constants.get(&v)?.clone();
            inst.regs_mut()[0].0 = to;
            Some(inst)
        };
        // Every other spilled register gets a slot, and each instruction that names it a
        // register of its own.
        let mut slot_of: HashMap<u32, u32> = HashMap::new();
        let mut ordered: Vec<u32> = spilled.iter().copied().collect();
        ordered.sort_unstable();
        for v in ordered {
            slot_of.insert(v, slots.len() as u32);
            slots.push(code.classes[v as usize]);
        }
        let class_of = code.classes.clone();
        let classes = &mut code.classes;
        let mut temp = |class: u8, short: &mut HashSet<u32>| {
            classes.push(class);
            short.insert(classes.len() as u32 - 1);
            Reg::V(classes.len() as u32 - 1)
        };
        for block in &mut code.blocks {
            let mut out = Vec::with_capacity(block.len());
            for mut inst in std::mem::take(block) {
                let slot = |reg: Reg| match reg {
                    Reg::V(v) => slot_of.get(&v).map(|&slot| (slot, slots[slot as usize])),
                    Reg::P(_) => None,
                };
                if inst.is_constant() && matches!(inst.regs()[0].0, Reg::V(v) if constants.contains_key(&v)) {
                    continue;
                }
                if inst.is_copy() {
                    let (src, dst) = (inst.regs()[0].0, inst.regs()[1].0);
                    if matches!(src, Reg::V(v) if constants.contains_key(&v)) {
                        if let Some((to, class)) = slot(dst) {
                            let through = temp(class, &mut short);
                            out.extend(constant(src, through));
                            out.push(machine.store(to, class, through));
                        } else {
                            out.extend(constant(src, dst));
                        }
                        continue;
                    }
                    match (slot(src), slot(dst)) {
                        (Some((from, class)), None) => out.push(machine.load(from, class, dst)),
                        (None, Some((to, class))) => out.push(machine.store(to, class, src)),
                        (Some((from, class)), Some((to, _))) => {
                            let through = temp(class, &mut short);
                            out.push(machine.load(from, class, through));
                            out.push(machine.store(to, class, through));
                        }
                        (None, None) => out.push(inst),
                    }
                    continue;
                }
                let mut again: Vec<(Reg, Reg)> = Vec::new();
                for &(reg, _) in inst.regs() {
                    if let Reg::V(v) = reg
                        && constants.contains_key(&v)
                        && !again.iter().any(|&(old, _)| old == reg)
                    {
                        let class = class_of[v as usize];
                        again.push((reg, temp(class, &mut short)));
                    }
                }
                for &(old, new) in &again {
                    out.extend(constant(old, new));
                    inst.regs_mut().iter_mut().filter(|(reg, _)| *reg == old).for_each(|(reg, _)| *reg = new);
                }
                let mut replaced: Vec<(Reg, Reg, u32, u8, bool, bool)> = Vec::new();
                for &(reg, role) in inst.regs() {
                    let Some((slot, class)) = slot(reg) else { continue };
                    let (reads, writes) = (matches!(role, Role::Use | Role::UseDef), matches!(role, Role::Def | Role::UseDef));
                    if let Some(entry) = replaced.iter_mut().find(|entry| entry.0 == reg) {
                        entry.4 |= reads;
                        entry.5 |= writes;
                    } else {
                        replaced.push((reg, temp(class, &mut short), slot, class, reads, writes));
                    }
                }
                for (reg, _) in inst.regs_mut() {
                    if let Some(entry) = replaced.iter().find(|entry| entry.0 == *reg) {
                        *reg = entry.1;
                    }
                }
                for &(_, through, slot, class, reads, _) in &replaced {
                    if reads {
                        out.push(machine.load(slot, class, through));
                    }
                }
                out.push(inst);
                for &(_, through, slot, class, _, writes) in &replaced {
                    if writes {
                        out.push(machine.store(slot, class, through));
                    }
                }
            }
            *block = out;
        }
    }
    Err("register allocation did not settle".to_owned())
}
