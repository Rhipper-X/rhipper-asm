//! Register allocation for any processor: a linear scan over the ranges in which values live.
//!
//! The instructions are a target's own; the allocator asks each only which registers it reads
//! and writes. A register of the machine is named by a number the target chooses, and occupies
//! one or more *units*: what two registers share when writing one changes the other (the two
//! singles of a double). A virtual register is given one unit of its class's list.
//!
//! A virtual register holds a value in ranges: from where it is written to where that value is
//! last read, by the liveness of the blocks, so a register is not held where it is dead between
//! two lives, in a block its value does not pass through or from its last reading to its next
//! writing. A register of the machine that an instruction names is busy from where it is
//! written to where it is last read, and through a call for the ones the call does not keep; no
//! virtual register whose ranges meet such a place gets its unit. That is what keeps values
//! across calls in the registers a callee saves, or in the frame.
//!
//! Before the scan, two registers a copy joins are made one where they hold values at the same
//! places and those values are the same: from a copy between them until either is next
//! written, on every way there. What the scan and the check after it see is then one register.
//!
//! The scan takes the virtual registers in the order their values begin, and gives each a unit
//! free in all its ranges. Registers that copies join and that never hold values at the same
//! place are a family: the first of one the scan comes to takes a unit for all of them if one
//! is free for all, and every copy among them is then no instruction. A register alone prefers
//! the register of the machine it is copied from or to, then the unit of one it is copied with,
//! then a unit no other register will want meanwhile and whose use costs the function no save.
//!
//! When no unit is free, what goes to a slot of the frame is what costs least for what it
//! frees: the register itself, or the ones that hold some unit in its ranges, each counted by
//! how often it is read and written (more in a loop) over how long it is held. Each instruction
//! that reads a register in the frame loads it into a register of its own just before, each
//! that writes it stores it just after, and the scan runs again. Those short registers are
//! never sent to the frame, so the scan ends. A value that one instruction makes of nothing (a
//! number, an address) has no slot: it is made again where it is read. In the end, slots whose
//! values are never there at the same time are one.

use std::collections::{BTreeMap, HashMap, HashSet};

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
    /// The units a function gives back as it got them: the first use of one costs the function
    /// a save and a load.
    fn kept(&self) -> u64 {
        0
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

/// Places of the function where a register holds a value: each from a place to a place, both
/// counted, in order and apart. An instruction is two places, where it reads and where it writes.
type Ranges = Vec<(u32, u32)>;

/// What the scan knows of the function before it gives anything.
struct Lives {
    /// Where each virtual register holds a value.
    ranges: Vec<Ranges>,
    /// For each unit, where a register of the machine holds it.
    blocked: Vec<Ranges>,
    /// How often each virtual register is read or written, an instruction in a loop counting
    /// for more.
    refs: Vec<f32>,
    /// How much an instruction of each block counts.
    often: Vec<f32>,
    /// The virtual registers that hold a value where each block begins, and where it ends.
    live_in: Vec<Vec<u64>>,
    live_out: Vec<Vec<u64>>,
}

fn bit(set: &[u64], v: u32) -> bool {
    set[v as usize / 64] >> (v % 64) & 1 != 0
}

fn set_bit(set: &mut [u64], v: u32) {
    set[v as usize / 64] |= 1 << (v % 64);
}

/// Ranges in order with those that touch made one.
fn joined(mut ranges: Ranges) -> Ranges {
    ranges.sort_unstable();
    let mut out: Ranges = Vec::with_capacity(ranges.len());
    for (from, to) in ranges {
        match out.last_mut() {
            Some(last) if from <= last.1 + 1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

/// Whether any place is in both.
fn overlap(a: &[(u32, u32)], b: &[(u32, u32)]) -> bool {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].1 < b[j].0 {
            i += 1;
        } else if b[j].1 < a[i].0 {
            j += 1;
        } else {
            return true;
        }
    }
    false
}

/// How much an instruction of each block counts: eight times more for each loop it is in. A
/// loop is the blocks from one a later block goes back to, to the last that does.
fn often(succs: &[Vec<usize>]) -> Vec<f32> {
    let mut last: HashMap<usize, usize> = HashMap::new();
    for (b, succs) in succs.iter().enumerate() {
        for &succ in succs.iter().filter(|&&succ| succ <= b) {
            let entry = last.entry(succ).or_insert(b);
            *entry = (*entry).max(b);
        }
    }
    let mut depth = vec![0i32; succs.len()];
    for (head, last) in last {
        depth[head..=last].iter_mut().for_each(|depth| *depth += 1);
    }
    depth.into_iter().map(|depth| 8f32.powi(depth.min(4))).collect()
}

/// Where the virtual registers hold values, by the liveness of the blocks, and where the
/// registers of the machine do.
fn analyse<I: MachInst, M: Machine<I>>(code: &Code<I>, machine: &M) -> Lives {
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

    let often = often(&code.succs);
    let mut refs = vec![0f32; code.classes.len()];
    // Each piece of a register's life: the register, and from where to where.
    let mut pieces: Vec<(u32, u32, u32)> = Vec::new();
    // Where the value each register holds at the place of the walk is last read, if it holds one.
    const DEAD: u32 = u32::MAX;
    let mut ends = vec![DEAD; code.classes.len()];
    let mut open: Vec<u32> = Vec::new();
    let mut blocked: Vec<Ranges> = vec![Vec::new(); 64];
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
        if end > first {
            for (w, &word) in live_out[b].iter().enumerate() {
                let mut word = word;
                while word != 0 {
                    let v = w as u32 * 64 + word.trailing_zeros();
                    word &= word - 1;
                    ends[v as usize] = 2 * end - 1;
                    open.push(v);
                }
            }
        }
        let mut live_end: HashMap<u8, u32> = HashMap::new();
        for (n, inst) in block.iter().enumerate().rev() {
            let at = 2 * (first + n as u32);
            block_units(inst.clobbers(), at + 1, at + 1);
            for &(reg, role) in inst.regs() {
                match (reg, role) {
                    (Reg::V(v), Role::Use) => refs[v as usize] += often[b],
                    (Reg::V(v), _) => {
                        refs[v as usize] += often[b];
                        let from = if role == Role::Tmp { at } else { at + 1 };
                        let to = std::mem::replace(&mut ends[v as usize], DEAD);
                        pieces.push((v, from, if to == DEAD { at + 1 } else { to }));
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
                match (reg, role) {
                    (Reg::V(v), Role::Use | Role::UseDef) if ends[v as usize] == DEAD => {
                        ends[v as usize] = at;
                        open.push(v);
                    }
                    (Reg::P(p), Role::Use | Role::UseDef) => {
                        live_end.entry(p).or_insert(at);
                    }
                    _ => {}
                }
            }
        }
        for (p, until) in live_end {
            block_units(machine.units(p), 2 * first, until);
        }
        for v in open.drain(..) {
            let to = std::mem::replace(&mut ends[v as usize], DEAD);
            if to != DEAD {
                pieces.push((v, 2 * first, to));
            }
        }
        first = end;
    }
    let mut ranges: Vec<Ranges> = vec![Vec::new(); code.classes.len()];
    for (v, from, to) in pieces {
        ranges[v as usize].push((from, to));
    }
    Lives {
        ranges: ranges.into_iter().map(joined).collect(),
        blocked: blocked.into_iter().map(joined).collect(),
        refs,
        often,
        live_in,
        live_out,
    }
}

/// The ranges in which a unit is held, each by its first place: its last, and the virtual
/// register that holds it there, or [`MACHINE`].
type Held = BTreeMap<u32, (u32, u32)>;

/// What holds a unit where a register of the machine does.
const MACHINE: u32 = u32::MAX;

/// What holds the unit at any place of the ranges.
fn holders(held: &Held, ranges: &[(u32, u32)], out: &mut Vec<u32>) {
    for &(from, to) in ranges {
        for (_, &(last, v)) in held.range(..=to).rev() {
            if last < from {
                break;
            }
            if !out.contains(&v) {
                out.push(v);
            }
        }
    }
}

fn free(held: &Held, ranges: &[(u32, u32)]) -> bool {
    ranges.iter().all(|&(from, to)| held.range(..=to).next_back().is_none_or(|(_, &(last, _))| last < from))
}

/// The unit to give: of those that are free, the most wanted, and else the first of the list
/// that no other register wants meanwhile, and else the first.
fn choose(candidates: &[u8], wanted: &[(u8, f32)], free: impl Fn(u8) -> bool, spoken: impl Fn(u8) -> bool) -> Option<u8> {
    let mut wanted: Vec<(u8, f32)> = wanted.iter().copied().filter(|(unit, _)| candidates.contains(unit)).collect();
    wanted.sort_by(|a, b| b.1.total_cmp(&a.1));
    let wanted = wanted.iter().map(|&(unit, _)| unit);
    let unspoken = candidates.iter().copied().filter(|&unit| !spoken(unit));
    wanted.chain(unspoken).chain(candidates.iter().copied()).find(|&unit| free(unit))
}

fn want(wanted: &mut Vec<(u8, f32)>, unit: u8, much: f32) {
    match wanted.iter_mut().find(|entry| entry.0 == unit) {
        Some(entry) => entry.1 += much,
        None => wanted.push((unit, much)),
    }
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

fn root(family: &mut [u32], mut v: u32) -> u32 {
    while family[v as usize] != v {
        family[v as usize] = family[family[v as usize] as usize];
        v = family[v as usize];
    }
    v
}

/// One scan: the unit of each virtual register that got one, and the registers that go to the
/// frame instead. `short` are the registers a value in the frame is in for one instruction.
#[allow(clippy::type_complexity)]
fn scan<I: MachInst, M: Machine<I>>(code: &Code<I>, machine: &M, short: &HashSet<u32>) -> Result<(Vec<Option<u8>>, HashSet<u32>), String> {
    let lives = analyse(code, machine);
    let count = code.classes.len();
    // What a copy is between: the units of the machine's registers each virtual register is
    // copied from or to, the other virtual registers, and how much each copy counts.
    let mut fixed: Vec<Vec<(u8, f32)>> = vec![Vec::new(); count];
    let mut partners: Vec<Vec<(u32, f32)>> = vec![Vec::new(); count];
    let mut copies: Vec<(f32, u32, u32)> = Vec::new();
    for (inst, &much) in code.blocks.iter().zip(&lives.often).flat_map(|(block, much)| block.iter().map(move |inst| (inst, much))) {
        if !inst.is_copy() {
            continue;
        }
        match (inst.regs()[0].0, inst.regs()[1].0) {
            (Reg::V(a), Reg::V(b)) if a != b => {
                partners[a as usize].push((b, much));
                partners[b as usize].push((a, much));
                copies.push((much, a, b));
            }
            (Reg::V(v), Reg::P(p)) | (Reg::P(p), Reg::V(v)) => want(&mut fixed[v as usize], machine.units(p).trailing_zeros() as u8, much),
            _ => {}
        }
    }
    // A family is registers copies join that never hold values at the same place: one unit
    // for all of them makes every copy among them no instruction. The copies that count most
    // choose first who is of a family.
    let mut family: Vec<u32> = (0..count as u32).collect();
    let mut whole: Vec<Ranges> = lives.ranges.clone();
    copies.sort_by(|a, b| b.0.total_cmp(&a.0));
    for &(_, a, b) in &copies {
        let (a, b) = (root(&mut family, a), root(&mut family, b));
        if a == b || code.classes[a as usize] != code.classes[b as usize] || overlap(&whole[a as usize], &whole[b as usize]) {
            continue;
        }
        family[b as usize] = a;
        let mut both = std::mem::take(&mut whole[b as usize]);
        both.append(&mut whole[a as usize]);
        whole[a as usize] = joined(both);
    }
    let mut members: Vec<Vec<u32>> = vec![Vec::new(); count];
    let mut family_wants: Vec<Vec<(u8, f32)>> = vec![Vec::new(); count];
    for v in (0..count as u32).filter(|&v| !lives.ranges[v as usize].is_empty()) {
        let of = root(&mut family, v) as usize;
        members[of].push(v);
        for &(unit, much) in &fixed[v as usize] {
            want(&mut family_wants[of], unit, much);
        }
    }
    // Where each unit is wanted: wherever a register copied from or to it holds a value.
    let mut wishes: Vec<Ranges> = vec![Vec::new(); 64];
    for (v, fixed) in fixed.iter().enumerate() {
        for &(unit, _) in fixed {
            wishes[unit as usize].extend(&lives.ranges[v]);
        }
    }
    let wishes: Vec<Ranges> = wishes.into_iter().map(joined).collect();
    // The registers whose values would be made again where they are read and not kept in the
    // frame: sending one costs no store, and no memory is read.
    let mut writes: Vec<(u32, bool)> = vec![(0, false); count];
    for inst in code.blocks.iter().flatten() {
        for &(reg, role) in inst.regs() {
            if let (Reg::V(v), true) = (reg, role != Role::Use) {
                writes[v as usize] = (writes[v as usize].0 + 1, inst.is_constant());
            }
        }
    }
    let remade: Vec<bool> = writes.iter().map(|&(count, constant)| count == 1 && constant).collect();
    // What sending a register to the frame costs for what it frees: how often it is read and
    // written, over how long it holds a value, and half that for one made again. One that
    // holds a value for one instruction frees nothing, and is never sent.
    let weight: Vec<f32> = (0..count)
        .map(|v| {
            let ranges = &lives.ranges[v];
            let length: u32 = ranges.iter().map(|&(from, to)| to - from + 1).sum();
            let tiny = ranges.len() == 1 && length <= 2;
            if tiny || short.contains(&(v as u32)) {
                f32::INFINITY
            } else {
                lives.refs[v] * if remade[v] { 0.5 } else { 1.0 } / length as f32
            }
        })
        .collect();

    let mut held: Vec<Held> = vec![Held::new(); 64];
    for (unit, ranges) in lives.blocked.iter().enumerate() {
        held[unit].extend(ranges.iter().map(|&(from, to)| (from, (to, MACHINE))));
    }
    let hold = |held: &mut Held, v: u32| held.extend(lives.ranges[v as usize].iter().map(|&(from, to)| (from, (to, v))));
    let mut order: Vec<u32> = (0..count as u32).filter(|&v| !lives.ranges[v as usize].is_empty()).collect();
    order.sort_by_key(|&v| (lives.ranges[v as usize][0].0, lives.ranges[v as usize].last().map(|range| range.1)));
    let mut units: Vec<Option<u8>> = vec![None; count];
    let mut spilled: HashSet<u32> = HashSet::new();
    let mut reached = vec![false; count];
    let mut tried = vec![false; count];
    // The units whose first use would cost a save.
    let mut unused = machine.kept();
    for &cur in &order {
        reached[cur as usize] = true;
        if units[cur as usize].is_some() || spilled.contains(&cur) {
            continue;
        }
        let candidates = machine.candidates(code.classes[cur as usize]);
        let of = root(&mut family, cur) as usize;
        // The first of a family the scan comes to takes a unit for all of it, if one is free
        // wherever any of them holds a value.
        if members[of].len() > 1 && !std::mem::replace(&mut tried[of], true) {
            let spoken = |unit: u8| unused >> unit & 1 != 0 || overlap(&wishes[unit as usize], &whole[of]);
            if let Some(unit) = choose(candidates, &family_wants[of], |unit| free(&held[unit as usize], &whole[of]), spoken) {
                unused &= !(1 << unit);
                for &member in &members[of] {
                    units[member as usize] = Some(unit);
                    hold(&mut held[unit as usize], member);
                }
                continue;
            }
        }
        // A unit is spoken for where another register wants it meanwhile, or where its first
        // use would cost the function a save: it is given only when no other is free.
        let ranges = &lives.ranges[cur as usize];
        let mut wanted = family_wants[of].clone();
        for &(unit, much) in &fixed[cur as usize] {
            want(&mut wanted, unit, much);
        }
        for &(other, much) in &partners[cur as usize] {
            if let Some(unit) = units[other as usize] {
                want(&mut wanted, unit, 2.0 * much);
            }
        }
        let spoken = |unit: u8| unused >> unit & 1 != 0 || overlap(&wishes[unit as usize], ranges);
        if let Some(unit) = choose(candidates, &wanted, |unit| free(&held[unit as usize], ranges), spoken) {
            unused &= !(1 << unit);
            units[cur as usize] = Some(unit);
            hold(&mut held[unit as usize], cur);
            continue;
        }
        // No unit is free: the one whose holders cost least to send away, if that is less than
        // sending this one. A holder the scan has not come to only loses the unit its family
        // took for it, and is given another in its turn.
        let mut cheapest: Option<(f32, u8, Vec<u32>)> = None;
        for &unit in candidates {
            let mut holders_of = Vec::new();
            holders(&held[unit as usize], ranges, &mut holders_of);
            if holders_of.contains(&MACHINE) {
                continue;
            }
            let cost: f32 = holders_of
                .iter()
                .map(|&v| if reached[v as usize] { weight[v as usize] } else { partners[v as usize].iter().map(|&(_, much)| much).sum() })
                .sum();
            if cost.is_finite() && cheapest.as_ref().is_none_or(|&(least, ..)| cost < least) {
                cheapest = Some((cost, unit, holders_of));
            }
        }
        match cheapest {
            Some((cost, unit, holders_of)) if cost < weight[cur as usize] => {
                for v in holders_of {
                    for (from, _) in &lives.ranges[v as usize] {
                        held[unit as usize].remove(from);
                    }
                    units[v as usize] = None;
                    if reached[v as usize] {
                        spilled.insert(v);
                    }
                }
                units[cur as usize] = Some(unit);
                hold(&mut held[unit as usize], cur);
            }
            _ if weight[cur as usize].is_finite() => {
                spilled.insert(cur);
            }
            _ => return Err("the instruction needs more registers than the machine has".to_owned()),
        }
    }
    Ok((units, spilled))
}

fn holds_at(ranges: &[(u32, u32)], place: u32) -> bool {
    let after = ranges.partition_point(|&(from, _)| from <= place);
    after > 0 && ranges[after - 1].1 >= place
}

/// Whether two registers a copy joins may be one: at no place do both hold a value unless the
/// two values are the same, which they are from a copy between them until either is next
/// written, on every way to the place.
fn same_where_both<I: MachInst>(code: &Code<I>, preds: &[Vec<usize>], lives: &Lives, a: u32, b: u32) -> bool {
    // What an instruction does to the two being the same: makes them so, ends it, or neither.
    let effect = |inst: &I| {
        let writes = |v: u32| inst.regs().iter().any(|&(reg, role)| reg == Reg::V(v) && role != Role::Use);
        let joins = |from: u32, to: u32| inst.regs()[0].0 == Reg::V(from) && inst.regs()[1].0 == Reg::V(to);
        if inst.is_copy() && (joins(a, b) || joins(b, a)) {
            Some(true)
        } else if writes(a) || writes(b) {
            Some(false)
        } else {
            None
        }
    };
    let last: Vec<Option<bool>> = code.blocks.iter().map(|block| block.iter().rev().find_map(effect)).collect();
    // Whether they are the same where each block begins: so on every way into it, and never
    // where the function begins or where nothing comes.
    let mut same_in: Vec<bool> = preds.iter().enumerate().map(|(n, preds)| n != 0 && !preds.is_empty()).collect();
    let mut changed = true;
    while changed {
        changed = false;
        for n in 0..code.blocks.len() {
            if same_in[n] && !preds[n].iter().all(|&pred| last[pred].unwrap_or(same_in[pred])) {
                same_in[n] = false;
                changed = true;
            }
        }
    }
    let (of_a, of_b) = (&lives.ranges[a as usize], &lives.ranges[b as usize]);
    let both = |place: u32| holds_at(of_a, place) && holds_at(of_b, place);
    let mut at = 0u32;
    for (block, &same) in code.blocks.iter().zip(&same_in) {
        let mut same = same;
        for inst in block {
            let after = effect(inst).unwrap_or(same);
            // An instruction that writes one before it has read all it reads ends it sooner.
            let early = inst.regs().iter().any(|&(reg, role)| role == Role::Tmp && (reg == Reg::V(a) || reg == Reg::V(b)));
            if ((!same || early) && both(at)) || (!after && both(at + 1)) {
                return false;
            }
            same = after;
            at += 2;
        }
    }
    true
}

/// Makes one register of two that a copy joins and that hold values at the same places, where
/// those values are the same: the copy is then no instruction, and a value a loop carries
/// needs no second register for what is read of it after the loop. Two that never hold values
/// at the same place are left to the scan, which gives them one unit where it can and is free
/// to give them two.
fn join_copies<I: MachInst, M: Machine<I>>(code: &mut Code<I>, machine: &M) {
    let copy = |inst: &I| match (inst.is_copy(), inst.regs()) {
        (true, &[(Reg::V(a), _), (Reg::V(b), _), ..]) => Some((a, b)),
        _ => None,
    };
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); code.blocks.len()];
    for (b, succs) in code.succs.iter().enumerate() {
        succs.iter().for_each(|&succ| preds[succ].push(b));
    }
    // Joining two changes where they hold values, so each round joins pairs that share no
    // register, and the next looks again.
    for _ in 0..8 {
        if !code.blocks.iter().flatten().filter_map(copy).any(|(a, b)| a != b) {
            return;
        }
        let lives = analyse(code, machine);
        let mut renamed: HashMap<u32, u32> = HashMap::new();
        let mut taken: HashSet<u32> = HashSet::new();
        for (a, b) in code.blocks.iter().flatten().filter_map(copy) {
            if a == b
                || taken.contains(&a)
                || taken.contains(&b)
                || code.classes[a as usize] != code.classes[b as usize]
                || !overlap(&lives.ranges[a as usize], &lives.ranges[b as usize])
                || !same_where_both(code, &preds, &lives, a, b)
            {
                continue;
            }
            taken.extend([a, b]);
            renamed.insert(b, a);
        }
        if renamed.is_empty() {
            return;
        }
        for block in &mut code.blocks {
            for inst in block.iter_mut() {
                for (reg, _) in inst.regs_mut() {
                    if let Reg::V(v) = *reg
                        && let Some(&to) = renamed.get(&v)
                    {
                        *reg = Reg::V(to);
                    }
                }
            }
            block.retain(|inst| copy(inst).is_none_or(|(a, b)| a != b));
        }
    }
}

/// Follows every block with the units given, and stops the program if a register is read where
/// its unit holds another's value, or does not hold at the end of a block what the blocks after
/// it read. The scan's own ranges are not asked: only the liveness of the blocks.
fn verify<I: MachInst, M: Machine<I>>(code: &Code<I>, machine: &M, units: &[Option<u8>]) {
    let lives = analyse(code, machine);
    let unit_of = |v: u32| usize::from(units[v as usize].expect("every register an instruction names is allocated"));
    let live = |set: &[u64]| (0..units.len() as u32).filter(|&v| bit(set, v)).collect::<Vec<u32>>();
    for (b, block) in code.blocks.iter().enumerate() {
        let mut holds: Vec<Option<u32>> = vec![None; 64];
        for v in live(&lives.live_in[b]) {
            assert!(holds[unit_of(v)].is_none(), "block {b}: v{v} comes in where another does");
            holds[unit_of(v)] = Some(v);
        }
        for inst in block {
            let reads = |reg: Reg, role: Role| match (reg, role) {
                (Reg::V(v), Role::Use | Role::UseDef) => Some(v),
                _ => None,
            };
            let mut gone = inst.clobbers();
            for &(reg, role) in inst.regs() {
                if let Some(v) = reads(reg, role) {
                    assert_eq!(holds[unit_of(v)], Some(v), "block {b}: v{v} is read where another is");
                }
                let mask = match reg {
                    Reg::V(v) => 1 << unit_of(v),
                    Reg::P(p) => machine.units(p),
                };
                if role == Role::Tmp {
                    let shared = inst.regs().iter().filter_map(|&(reg, role)| reads(reg, role)).any(|v| mask >> unit_of(v) & 1 != 0);
                    assert!(!shared, "block {b}: written before a register in the same unit is read");
                }
                if matches!(reg, Reg::P(_)) && role != Role::Use {
                    gone |= mask;
                }
            }
            for (unit, holds) in holds.iter_mut().enumerate() {
                if gone >> unit & 1 != 0 {
                    *holds = None;
                }
            }
            for &(reg, role) in inst.regs() {
                if let (Reg::V(v), true) = (reg, role != Role::Use) {
                    assert!(gone >> unit_of(v) & 1 == 0, "block {b}: v{v} is written where the instruction destroys");
                    holds[unit_of(v)] = Some(v);
                }
            }
        }
        for v in live(&lives.live_out[b]) {
            assert_eq!(holds[unit_of(v)], Some(v), "block {b}: v{v} is not there for the blocks after");
        }
    }
}

/// Gives every virtual register a unit, rewriting the instructions round the values that go to
/// the frame.
pub fn allocate<I: MachInst + Clone, M: Machine<I>>(code: &mut Code<I>, machine: &M) -> Result<Alloc, String> {
    let mut slots: Vec<u8> = Vec::new();
    let mut short: HashSet<u32> = HashSet::new();
    join_copies(code, machine);
    for _ in 0..64 {
        let (units, mut spilled) = scan(code, machine, &short)?;
        if spilled.is_empty() {
            if machine.names_slots() && !slots.is_empty() {
                slots = share_slots(code, &slots);
            }
            if cfg!(debug_assertions) {
                verify(code, machine, &units);
            }
            let used = units.iter().flatten().fold(0u64, |used, &unit| used | 1 << unit);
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
                    // What is written early is written all the same: its value goes to the slot too.
                    let (reads, writes) = (matches!(role, Role::Use | Role::UseDef), role != Role::Use);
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
