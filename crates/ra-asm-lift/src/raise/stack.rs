//! The stack pointer as a symbol: every value that is `rsp at entry + k` for a constant `k`, over
//! the machine IR of a function. From it: the frame the function uses below its entry stack
//! pointer, the stack slots above it that it reads, which are its stack-passed arguments, and the
//! bytes it pops on return beyond the return address, which an x86 `stdcall` or `thiscall`
//! function does.
//!
//! The analysis is a forward dataflow over the blocks. Its state is the offset of the stack
//! pointer slot (`None` when the function moved it by a run-time amount) and a map from SSA values
//! to offsets. A call to a lifted function moves the offset by the return address the callee pops
//! (none on ARM64, whose `bl` leaves it in the link register) and by what else it pops; the pre-
//! and post-indexed ARM64 forms are an add and a store to `sp`, followed like any other; an import
//! wrapper, which runs in place of the native call, moves it
//! by nothing; an indirect x86 call moves it by an amount only the callee knows. A call through
//! a vtable slot whose functions pop different amounts moves it by the amount of those that can
//! take the arguments there: a callee pops only what its caller passed, and the stack bytes that
//! hold a callee-saved register's value from the entry (the prologue's `push esi`) are no
//! argument, since that value means nothing to the function. By the same rule an indirect x86
//! call whose callee no one knows pops nothing when such a save lies right above its return
//! address. A callee whose stack arguments lie in the function's own (a tail jump through a vtable
//! slot, `jmp [eax + 4]`, hands the caller's arguments on as they are) reads them there: they are
//! the function's parameters, as many as the widest of its possible callees takes, even when a
//! runtime class's method shares the slot and keeps the call indirect.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use ra_asm_ir::{BinOp, Callee, Cast, Function, Inst, Operand, Terminator, Type, ValueId};

use super::Target;
use super::assume::{self, Assumption, Step};
use super::liveness::{CallKind, GPRS, Slot, call_kind, reverse_post_order};

/// What the stack analysis found.
#[derive(Debug, Clone, Default)]
pub struct StackInfo {
    /// The lowest offset below the entry stack pointer the function touches (a negative number
    /// or zero), through a push, a frame or a store.
    pub min_offset: i64,
    /// The highest offset above the entry stack pointer the function touches, exclusive.
    pub max_offset: i64,
    /// The offsets at or past the first stack argument the function reads, with the width of the
    /// widest read, in bits.
    pub argument_reads: BTreeMap<i64, u16>,
    /// The function moves the stack pointer by a run-time amount somewhere.
    pub dynamic: bool,
    /// The bytes the function moves the stack pointer down by constants after the analysis lost
    /// it: a frame realigned with `and esp, -16` and then probed for (`mov eax, N; call
    /// __chkstk`), and the pushes after. Room the frame needs below what `min_offset` places.
    pub dynamic_below: i64,
    /// The function moves the stack pointer by an amount no constant gives (an `alloca`'s
    /// `sub esp, eax` with `eax` unknown): [`Self::dynamic_below`] does not bound its frame. A
    /// stack pointer lost only to a call that pops an unknown amount moves up, which needs no room.
    pub dynamic_unmeasured: bool,
    /// The address of a stack argument leaves the stack arithmetic: stored to memory, passed on,
    /// or added to a register. A `va_list`, or a pointer to the arguments: the function reads
    /// them through it, not only by their slots.
    pub argument_address_escapes: bool,
    /// The address of a home slot (o32's `a0` to `a3` words the caller reserves below its stack
    /// arguments) leaves the stack arithmetic: a variadic function hands on its entry stack
    /// pointer, as a `printf` stub does to the BIOS, which reads the fifth argument 16 bytes above.
    pub home_address_escapes: bool,
    /// The function stores into a stack argument's slot: a parameter changed in place, or a dead
    /// parameter's slot reused for a local (MSVC does, and takes its address), not a `va_list`.
    pub argument_area_written: bool,
    /// For each call site (the value of the call instruction's position, by block and index), the
    /// stack offset at the call: the caller's outgoing arguments start above it.
    pub call_offsets: HashMap<(usize, usize), i64>,
    /// The bytes the function pops on return beyond the return address: the `N` of `ret N`.
    pub pops: i64,
    /// Some of `argument_reads` are the universal call's words a jump through an unresolved
    /// pointer hands on, not reads the function's own code makes: how many its callers pass is
    /// theirs to say.
    pub forwards: bool,
    /// What the analysis relied on without seeing it hold, in the order of the function's code.
    /// That pushes and pops balance, where they do not visibly: at a block the paths reach with
    /// the stack at different depths, after which the analysis no longer knows the depth, and at
    /// a return whose depth is unknown or is not the one `pops` says, which the signature takes
    /// for every return. That the frame pointer is one, at a call into lifted code made while a
    /// callee-saved register holds an address of the frame: the register is taken to hold it
    /// after, and what is read through it later to be the frame and the arguments.
    pub assumptions: Vec<Assumption>,
    /// The callee-saved registers, as a mask by number, that hold their value from the entry at
    /// every return: the ones no path to a return writes, and the ones it writes after a save to
    /// the stack and reloads from it. A save is taken to stay as it was stored: a store through a
    /// pointer the analysis cannot place, and a callee, are taken not to reach it, which is the
    /// privacy of the frame the promotion lists on its own. None when the analysis did not
    /// settle; all of them for a function no path of which returns.
    pub kept: u64,
    /// Every return leaves the stack pointer where the others do, every block is reached at one
    /// depth, and every callee-saved register is back: the pushes and the pops of the function
    /// balance as the analysis read them.
    pub balanced: bool,
    /// The analysis took every call through a pointer whose callee it does not know as popping
    /// nothing (see [`analyze_resolved`]).
    pub plain: bool,
}

/// What a lifted callee does to the stack of its caller, as far as the inference knows it so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalleeStack {
    /// The bytes it pops beyond its return address; `None` for a function outside the lift (a
    /// runtime class's method in the same vtable slot), which pops what it pops.
    pub pops: Option<i64>,
    /// The bytes of stack arguments it reads, from the first stack argument up.
    pub arguments: i64,
    /// Its arguments are the universal words it hands on through a pointer ([`StackInfo::forwards`]):
    /// a caller's call passes what the caller pushed, and only a jump to it with the caller's own
    /// arguments as they came hands on the caller's.
    pub forwards: bool,
}

/// Analyzes `f`, whose state pointer is `state`. `call_pops` is what the lifted callee of a call
/// may do to the stack: one callee for a direct call, each function a vtable slot holds; `None`
/// for a callee it does not know.
// The names are the ones the analysis is written in: `f`, `n` blocks, `sp`, a block `b` and an
// instruction `i`.
pub fn analyze(
    f: &Function,
    state: ValueId,
    pointers: &HashMap<ValueId, Slot>,
    target: Target,
    call_pops: &dyn Fn(&Inst) -> Option<Vec<CalleeStack>>,
) -> StackInfo {
    analyze_with(f, state, pointers, target, call_pops, false)
}

/// [`analyze`], with the calls through a pointer whose callee no one knows resolved where the
/// function's own code says how. Such a call pops what its callee says at run time, and the
/// analysis loses the stack pointer after it: an argument read later is no argument read, and
/// the address of an argument slot handed to the callee makes the function look variadic. A
/// `cdecl` callee pops nothing, and then the caller's pushes and pops balance to the byte: so
/// the function is read once more with every such call popping nothing, and that reading stands
/// when it balances (every return at one depth, every block reached at one depth, every
/// callee-saved register back) where the first lost the stack pointer. A callee that pops its
/// arguments leaves the returns off by them, or a saved register read back from the wrong slot,
/// and the first reading stays.
pub fn analyze_resolved(
    f: &Function,
    state: ValueId,
    pointers: &HashMap<ValueId, Slot>,
    target: Target,
    call_pops: &dyn Fn(&Inst) -> Option<Vec<CalleeStack>>,
) -> StackInfo {
    let info = analyze_with(f, state, pointers, target, call_pops, false);
    if target.is_64() || !info.dynamic || info.dynamic_unmeasured {
        return info;
    }
    let mut plain = analyze_with(f, state, pointers, target, call_pops, true);
    if plain.balanced && !plain.dynamic && plain.pops >= 0 {
        plain.plain = true;
        return plain;
    }
    info
}

#[allow(clippy::many_single_char_names)]
fn analyze_with(
    f: &Function,
    state: ValueId,
    pointers: &HashMap<ValueId, Slot>,
    target: Target,
    call_pops: &dyn Fn(&Inst) -> Option<Vec<CalleeStack>>,
    plain: bool,
) -> StackInfo {
    let n = f.blocks.len();
    let order = reverse_post_order(f);
    let index_of: HashMap<_, _> = f.blocks.iter().enumerate().map(|(i, b)| (b.id, i)).collect();
    let preds = f.predecessors();
    let ptr = target.ptr();
    let pushed = target.pushed_return();
    let Slot::Gpr(sp) = target.sp() else { unreachable!() };
    let sp = usize::from(sp);
    // The registers at each block's entry: None = not reached yet.
    let mut entry: Vec<Option<Regs>> = vec![None; n];
    let mut exit: Vec<Option<Regs>> = vec![None; n];
    let mut at_entry = [None; GPRS];
    at_entry[sp] = Some(0);
    entry[0] = Some(at_entry);
    // The blocks that end, and those that start, with the stack pointer lost only to what a call
    // through a pointer popped.
    let mut lost_to_call: Vec<bool> = vec![false; n];
    let mut lost_at_entry: Vec<bool> = vec![false; n];
    // What each block's `ret` pops, by its own instruction.
    let mut ret_pops: Vec<Option<i64>> = vec![None; n];
    let mut saves_entry: Vec<Option<Saves>> = vec![None; n];
    let mut saves_exit: Vec<Option<Saves>> = vec![None; n];
    let intact = (0..GPRS).filter(|&r| r != sp && target.callee_saved(Slot::Gpr(r as u8))).fold(0u64, |m, r| m | 1 << r);
    saves_entry[0] = Some(Saves { intact, kept: intact, bytes: BTreeSet::new(), slots: BTreeMap::new() });
    let mut info = StackInfo::default();
    let mut symbolic: HashMap<ValueId, i64> = HashMap::new();
    // The values that are a constant: an x64 frame larger than a page moves the stack pointer by
    // a register (`mov eax, N; call __chkstk; sub rsp, rax`), which holds one.
    let mut constants: HashMap<ValueId, i64> = HashMap::new();
    // The values that are the stack pointer moved by a constant from where some read of it was,
    // placed or not, by the move: what a stack pointer the analysis lost still moves down by.
    let mut lost: HashMap<ValueId, i64> = HashMap::new();
    // Each block's moves down of a lost stack pointer, as of the last round.
    let mut moved_below: Vec<i64> = vec![0; n];
    // The values that are a callee-saved register's value from the entry, by the register.
    let mut entry_values: HashMap<ValueId, u8> = HashMap::new();
    // The values read back from where such a value was saved, by the register it was.
    let mut restored: HashMap<ValueId, u8> = HashMap::new();
    let mut settled = false;
    // The calls into lifted code, by block and index: whether a callee-saved register holds a
    // frame address there, as of the last round.
    let mut frame_pointers: BTreeMap<(usize, usize), bool> = BTreeMap::new();
    let _ = state;

    for _round in 0..8 {
        let mut changed = false;
        for &bi in &order {
            // Join the predecessors.
            if bi != 0 {
                let mut joined: Option<Regs> = None;
                let mut joined_saves: Option<Saves> = None;
                for p in preds.get(&f.blocks[bi].id).cloned().unwrap_or_default() {
                    let pi = index_of[&p];
                    joined = match (joined, exit[pi]) {
                        (None, x) | (x, None) => x,
                        (Some(a), Some(b)) => Some(join(a, b)),
                    };
                    joined_saves = match (joined_saves, &saves_exit[pi]) {
                        (None, x) => x.clone(),
                        (x, None) => x,
                        (Some(a), Some(b)) => Some(a.join(b)),
                    };
                }
                // A compiler keeps the stack pointer the same on every way into a block. A way in
                // that lost it only to what a call through a pointer popped (`call [eax + 92]`,
                // then the caller's `add esp, 8`) takes the offset the other ways agree on: the
                // read of an argument after the join (`mov ecx, [esp + 24]`) is one again, where
                // the function lost its third parameter and read a stale word of its frame.
                let mut known: Option<i64> = None;
                let (mut agree, mut any_lost, mut all_lost) = (true, false, true);
                for p in preds.get(&f.blocks[bi].id).into_iter().flatten() {
                    let pi = index_of[p];
                    let Some(regs) = exit[pi] else { continue };
                    match regs[sp] {
                        Some(k) => {
                            agree &= known.is_none_or(|other| other == k);
                            known = Some(k);
                        }
                        None if lost_to_call[pi] => any_lost = true,
                        None => {
                            agree = false;
                            all_lost = false;
                        }
                    }
                }
                if let Some(regs) = joined.as_mut()
                    && any_lost
                    && agree
                    && known.is_some()
                {
                    regs[sp] = known;
                }
                lost_at_entry[bi] = any_lost && all_lost && known.is_none();
                if joined != entry[bi] {
                    entry[bi] = joined;
                    changed = true;
                }
                if joined_saves != saves_entry[bi] {
                    saves_entry[bi] = joined_saves;
                    changed = true;
                }
            }
            let Some(mut regs) = entry[bi] else { continue };
            let mut saves = saves_entry[bi].clone().unwrap_or_default();
            // The constant each register holds, from a write in this block.
            let mut held: [Option<i64>; GPRS] = [None; GPRS];
            let mut moved = 0i64;
            // Whether the stack pointer, where it is lost, is lost only to what calls popped.
            let mut to_call = lost_at_entry[bi];
            // The writes of the stack pointer, each with its instruction's address and how far it
            // moves it.
            let mut sp_moves: Vec<(Option<u64>, Option<i64>)> = Vec::new();
            for (ii, i) in f.blocks[bi].instrs.iter().enumerate() {
                let first = target.first_stack_arg();
                let escapes = |at: &dyn Fn(i64) -> bool| {
                    let symbolic_arg = |o: &Operand| matches!(o, Operand::Local(v) if symbolic.get(v).is_some_and(|&k| at(k)));
                    match &i.inst {
                        Inst::Store { ptr, value, .. } => {
                            !matches!(ptr, Operand::Local(p) if pointers.contains_key(p)) && symbolic_arg(value)
                        }
                        Inst::Bin { op: BinOp::Add | BinOp::Sub, lhs, rhs, .. } => {
                            matches!((lhs, rhs), (Operand::Local(_), Operand::Local(_))) && (symbolic_arg(lhs) || symbolic_arg(rhs))
                        }
                        Inst::Load { .. } | Inst::Cast { .. } | Inst::ICmp { .. } | Inst::Bin { .. } => false,
                        other => other.uses().iter().any(|v| symbolic.get(v).is_some_and(|&k| at(k))),
                    }
                };
                if escapes(&|k| k >= first) {
                    info.argument_address_escapes = true;
                }
                let pushed = target.pushed_return();
                if pushed < first && escapes(&|k| (pushed..first).contains(&k)) {
                    info.home_address_escapes = true;
                }
                match &i.inst {
                    // A register read: symbolic when the register holds a stack offset. A frame
                    // pointer is one, from `mov ebp, esp`; the stale answer of an earlier round
                    // is dropped.
                    Inst::Load { ptr: Operand::Local(p), .. } if matches!(pointers.get(p), Some(Slot::Gpr(_))) => {
                        let Some(Slot::Gpr(r)) = pointers.get(p) else { unreachable!() };
                        if let Some(result) = i.result {
                            match regs[usize::from(*r)] {
                                Some(k) => symbolic.insert(result, k),
                                None => symbolic.remove(&result),
                            };
                            match held[usize::from(*r)] {
                                Some(c) => constants.insert(result, c),
                                None => constants.remove(&result),
                            };
                            if saves.intact & (1u64 << *r) != 0 {
                                entry_values.insert(result, *r);
                            } else {
                                entry_values.remove(&result);
                            }
                            if usize::from(*r) == sp {
                                lost.insert(result, 0);
                            } else {
                                lost.remove(&result);
                            }
                        }
                    }
                    Inst::Store { ptr: Operand::Local(p), value, .. } if matches!(pointers.get(p), Some(Slot::Gpr(_))) => {
                        let Some(Slot::Gpr(r)) = pointers.get(p) else { unreachable!() };
                        let k = match value {
                            Operand::Local(v) => symbolic.get(v).copied(),
                            _ => None,
                        };
                        if usize::from(*r) == sp {
                            // How far this write moves the stack pointer from where it was read.
                            let moved = match value {
                                Operand::Local(v) => lost.get(v).copied(),
                                _ => None,
                            };
                            sp_moves.push((i.address, moved));
                            // A block that takes its frame and gives it back ends where it began:
                            // the room is counted where it is taken, for a callee that is given
                            // the frame's lowest address writes there and the function never does.
                            info.min_offset = info.min_offset.min(k.unwrap_or(0));
                        }
                        regs[usize::from(*r)] = k;
                        held[usize::from(*r)] = match value {
                            Operand::Int(c) => i64::try_from(*c).ok(),
                            Operand::Local(v) => constants.get(v).copied(),
                            _ => None,
                        };
                        saves.intact &= !(1u64 << *r);
                        // A register reloaded from where its entry value was saved holds it again.
                        if matches!(value, Operand::Local(v) if restored.get(v) == Some(r)) {
                            saves.kept |= 1u64 << *r;
                        } else {
                            saves.kept &= !(1u64 << *r);
                        }
                        if usize::from(*r) == sp && k.is_none() {
                            info.dynamic = true;
                            if let Operand::Local(v) = value
                                && let Some(&d) = lost.get(v)
                            {
                                moved += (-d).max(0);
                            } else {
                                info.dynamic_unmeasured = true;
                                to_call = false;
                            }
                            // A push through a stack pointer the analysis lost writes where it cannot see.
                            saves.bytes.clear();
                            saves.slots.clear();
                        }
                    }
                    Inst::Bin {
                        op: BinOp::Add | BinOp::Sub, ty: Type::Int(bits), lhs: Operand::Local(l), rhs: Operand::Int(c), ..
                    } => {
                        let add = matches!(i.inst, Inst::Bin { op: BinOp::Add, .. });
                        let c = super::frame::signed(*c, *bits);
                        if let (Some(result), Some(&k)) = (i.result, symbolic.get(l)) {
                            symbolic.insert(result, if add { k.wrapping_add(c) } else { k.wrapping_sub(c) });
                        }
                        if let Some(result) = i.result {
                            match lost.get(l) {
                                Some(&d) => lost.insert(result, if add { d.wrapping_add(c) } else { d.wrapping_sub(c) }),
                                None => lost.remove(&result),
                            };
                        }
                    }
                    Inst::Bin { op: BinOp::Add, ty: Type::Int(bits), lhs: Operand::Int(c), rhs: Operand::Local(r), .. } => {
                        let c = super::frame::signed(*c, *bits);
                        if let (Some(result), Some(&k)) = (i.result, symbolic.get(r)) {
                            symbolic.insert(result, k.wrapping_add(c));
                        }
                        if let Some(result) = i.result {
                            match lost.get(r) {
                                Some(&d) => lost.insert(result, d.wrapping_add(c)),
                                None => lost.remove(&result),
                            };
                        }
                    }
                    // The stack pointer moved by a register that holds a constant.
                    Inst::Bin { op: BinOp::Add | BinOp::Sub, lhs: Operand::Local(l), rhs: Operand::Local(r), .. } => {
                        let add = matches!(i.inst, Inst::Bin { op: BinOp::Add, .. });
                        if let (Some(result), Some(&k), Some(&c)) = (i.result, symbolic.get(l), constants.get(r)) {
                            symbolic.insert(result, if add { k.wrapping_add(c) } else { k.wrapping_sub(c) });
                        }
                        if let Some(result) = i.result {
                            match (lost.get(l), constants.get(r)) {
                                (Some(&d), Some(&c)) => lost.insert(result, if add { d.wrapping_add(c) } else { d.wrapping_sub(c) }),
                                _ => lost.remove(&result),
                            };
                        }
                    }
                    // A realignment (`and esp, -16`, the probe's rounding) moves the stack pointer
                    // down by up to the alignment less one.
                    Inst::Bin { op: BinOp::And, ty: Type::Int(bits), lhs: Operand::Local(l), rhs: Operand::Int(c), .. } => {
                        if let Some(result) = i.result {
                            let c = super::frame::signed(*c, *bits);
                            match lost.get(l) {
                                Some(&d) if c < 0 => lost.insert(result, d.wrapping_add(c).wrapping_add(1)),
                                _ => lost.remove(&result),
                            };
                        }
                    }
                    // A 32-bit write of a constant (`mov eax, N`) widens it to the register.
                    Inst::Cast { cast: Cast::ZExt, from: Type::Int(bits), value: Operand::Int(c), .. } => {
                        if let Some(result) = i.result {
                            let mask = if *bits >= 64 { -1 } else { (1i128 << bits) - 1 };
                            match i64::try_from(c & mask) {
                                Ok(c) => constants.insert(result, c),
                                Err(_) => constants.remove(&result),
                            };
                        }
                    }
                    // The 32-bit model reads the pointer as a dword and widens it back: the same
                    // offset throughout.
                    Inst::Cast { cast, value: Operand::Local(v), .. }
                        if matches!(cast, Cast::IntToPtr | Cast::Trunc | Cast::ZExt | Cast::SExt) =>
                    {
                        if let (Some(result), Some(&k)) = (i.result, symbolic.get(v)) {
                            symbolic.insert(result, k);
                        }
                        if let Some(result) = i.result {
                            match lost.get(v).copied() {
                                Some(d) => lost.insert(result, d),
                                None => lost.remove(&result),
                            };
                            // The 32-bit push of a register stores its low dword.
                            match entry_values.get(v).copied().filter(|_| matches!(cast, Cast::Trunc | Cast::ZExt)) {
                                Some(r) => entry_values.insert(result, r),
                                None => entry_values.remove(&result),
                            };
                            // The 32-bit pop widens the dword it read; nothing reads the half above.
                            match restored.get(v).copied().filter(|_| matches!(cast, Cast::ZExt)) {
                                Some(r) => restored.insert(result, r),
                                None => restored.remove(&result),
                            };
                        }
                    }
                    Inst::Load { ty, ptr: Operand::Local(p), .. } => {
                        // A read of a whole save: the register's value from the entry.
                        if let Some(result) = i.result {
                            let whole = ty.bits().is_some_and(|bits| i64::from(bits) == ptr * 8);
                            match symbolic.get(p).and_then(|k| saves.slots.get(k)).copied().filter(|_| whole) {
                                Some(r) => restored.insert(result, r),
                                None => restored.remove(&result),
                            };
                        }
                        if let Some(&k) = symbolic.get(p) {
                            let bits = ty.bits().unwrap_or(64) as u16;
                            touch(&mut info, k, bits);
                            if k >= target.first_stack_arg() {
                                let e = info.argument_reads.entry(k).or_insert(0);
                                *e = (*e).max(bits);
                            }
                        }
                    }
                    Inst::Store { ty, ptr: Operand::Local(p), value, .. } => {
                        if let Some(&k) = symbolic.get(p) {
                            let bits = ty.bits().unwrap_or(64) as u16;
                            touch(&mut info, k, bits);
                            if k >= target.first_stack_arg() {
                                info.argument_area_written = true;
                            }
                            let bytes = k..k + i64::from(bits.div_ceil(8));
                            let saved = match value {
                                Operand::Local(v) if i64::from(bits / 8) == ptr => entry_values.get(v).copied(),
                                _ => None,
                            };
                            // A store over a save, or over a part of one, ends it.
                            saves.slots.retain(|&at, _| at + ptr <= bytes.start || at >= bytes.end);
                            if let Some(r) = saved {
                                saves.bytes.extend(bytes);
                                saves.slots.insert(k, r);
                            } else {
                                saves.bytes.retain(|b| !bytes.contains(b));
                            }
                        }
                    }
                    inst => {
                        if let Some(CallKind::State) = call_kind(inst) {
                            let callee = match inst {
                                Inst::Call { callee: Callee::Direct(name), .. } => Some(name.as_str()),
                                _ => None,
                            };
                            if let Some(k) = regs[sp] {
                                info.call_offsets.insert((bi, ii), k);
                            }
                            // The address of a stack argument in a register the callee may read
                            // leaves with the call as one pushed does: `lea ecx, [esp + 8]` before
                            // a method's call is `this` of an object passed by value, which the
                            // callee reads and writes where it stands.
                            if !target.is_64()
                                && (0..GPRS)
                                    .any(|r| r != sp && !target.callee_saved(Slot::Gpr(r as u8)) && regs[r].is_some_and(|k| k >= first))
                            {
                                info.argument_address_escapes = true;
                            }
                            // A host function cannot write a lifted register; lifted code can.
                            if callee.is_none_or(|name| name.starts_with("F_") || name == "ra_call") {
                                let held = (0..GPRS).any(|r| r != sp && target.callee_saved(Slot::Gpr(r as u8)) && regs[r].is_some());
                                frame_pointers.insert((bi, ii), held);
                            }
                            // The callee keeps the callee-saved registers and may write the rest.
                            for (r, offset) in regs.iter_mut().enumerate() {
                                if r != sp && !target.callee_saved(Slot::Gpr(r as u8)) {
                                    *offset = None;
                                }
                            }
                            held = [None; GPRS];
                            // An import wrapper runs in place of the native call: nothing was
                            // pushed and the stack pointer stays. For a lifted callee the machine
                            // model pushed the return address before the call and the callee
                            // popped it, and what else it pops: the stack pointer after the call is
                            // that much above the one the push left. An indirect x86 call pops what
                            // its callee says at run time.
                            match callee {
                                Some(name) if crate::import_of_wrapper(name).is_some() => {
                                    // A tail call to an import hands the function's own stack
                                    // arguments on: the wrapper reads them, so they are the
                                    // function's parameters.
                                    if let Some(symbol) = crate::import_of_wrapper(name)
                                        && name.len() > "imp_".len() + symbol.len()
                                    {
                                        // An import the table does not know takes the universal
                                        // arguments, so whatever the caller passed flows on; a
                                        // typed one reads its doubles as two dwords on x86.
                                        let kinds = match super::prototypes::typed(symbol) {
                                            Some(proto) => proto.params,
                                            None => vec![super::abi::Kind::Int; super::prototypes::arity(symbol).unwrap_or(8)],
                                        };
                                        let registers = if target.is_64() { target.int_param_slots().len() } else { 0 };
                                        let mut offset = target.first_stack_arg();
                                        for kind in kinds.iter().skip(registers) {
                                            let width = kind.stack_width(target.ptr());
                                            for k in (0..width).step_by(ptr as usize) {
                                                let e = info.argument_reads.entry(offset + k).or_insert(0);
                                                *e = (*e).max((ptr * 8) as u16);
                                            }
                                            offset += width;
                                        }
                                    }
                                }
                                _ => {
                                    // The amounts a callee that can take the arguments here pops:
                                    // the bytes it pops hold none of the entry values saved. A
                                    // callee no one knows (a slot a runtime class's vtable fills
                                    // too, a function pointer) pops nothing when the word above
                                    // the return address is such a save.
                                    let unknown = regs[sp].filter(|&k| saves.bytes.contains(&(k + pushed))).map(|_| 0);
                                    let pops = match call_pops(inst) {
                                        Some(callees) => {
                                            let possible: Vec<CalleeStack> = callees
                                                .into_iter()
                                                .filter(|&CalleeStack { pops, .. }| {
                                                    pops.is_none_or(|pops| {
                                                        regs[sp].is_none_or(|k| {
                                                            !(k + pushed..k + pushed + pops).any(|b| saves.bytes.contains(&b))
                                                        })
                                                    })
                                                })
                                                .collect();
                                            // The arguments in the function's own argument area,
                                            // above its return address.
                                            if let Some(k) = regs[sp] {
                                                let bytes = possible
                                                    .iter()
                                                    .filter(|c| !c.forwards || k >= 0)
                                                    .map(|c| c.arguments)
                                                    .max()
                                                    .unwrap_or(0);
                                                if k >= 0 && possible.iter().any(|c| c.forwards) {
                                                    info.forwards = true;
                                                }
                                                for at in ((k + first).max(first)..k + first + bytes).step_by(ptr as usize) {
                                                    touch(&mut info, at, (ptr * 8) as u16);
                                                    let e = info.argument_reads.entry(at).or_insert(0);
                                                    *e = (*e).max((ptr * 8) as u16);
                                                }
                                            }
                                            match possible.iter().map(|c| c.pops).collect::<Option<Vec<i64>>>() {
                                                Some(all) => all.first().copied().filter(|&pops| all.iter().all(|&p| p == pops)),
                                                None => unknown,
                                            }
                                        }
                                        None => {
                                            // A jump through a pointer no one resolves (`jmp
                                            // [ecx + 8]` through a structure of functions) with
                                            // the stack as the function was entered: the callee
                                            // takes the universal call's stack words from the
                                            // function's own argument area.
                                            if !target.is_64()
                                                && let Some(k) = regs[sp].filter(|&k| k >= 0)
                                            {
                                                let words = super::stubs::UNIVERSAL_DWORDS as i64;
                                                info.forwards = true;
                                                for at in (k + first..k + first + words * ptr).step_by(ptr as usize) {
                                                    touch(&mut info, at, (ptr * 8) as u16);
                                                    let e = info.argument_reads.entry(at).or_insert(0);
                                                    *e = (*e).max((ptr * 8) as u16);
                                                }
                                            }
                                            unknown
                                        }
                                    };
                                    match pops {
                                        Some(pops) => regs[sp] = regs[sp].map(|k| k + pushed + pops),
                                        // A callee pops arguments only where the call pushed its
                                        // return address: a machine with a link register has no
                                        // `ret N`, and the caller's frame is as it was.
                                        None if target.is_64() || plain || pushed == 0 => regs[sp] = regs[sp].map(|k| k + pushed),
                                        None => {
                                            to_call |= regs[sp].is_some();
                                            regs[sp] = None;
                                            info.dynamic = true;
                                        }
                                    }
                                }
                            }
                            // The callee's own frame lies below the stack pointer it returns with.
                            if let Some(top) = regs[sp] {
                                saves.bytes.retain(|&b| b >= top);
                                saves.slots.retain(|&at, _| at >= top);
                            } else {
                                saves.bytes.clear();
                                saves.slots.clear();
                            }
                        }
                    }
                }
            }
            moved_below[bi] = moved;
            // What the block's `ret` pops beyond the return address: the moves its own
            // instruction makes (the pop of the return address, then the `N` of `ret N`), which
            // read the same whether the analysis knows where the stack pointer is or not.
            if matches!(f.blocks[bi].terminator, Terminator::Ret(_)) {
                let at = f.blocks[bi].instrs.iter().rev().find_map(|i| i.address);
                let own: Vec<Option<i64>> = sp_moves.iter().filter(|(a, _)| at.is_some() && *a == at).map(|(_, d)| *d).collect();
                ret_pops[bi] = if own.is_empty() { None } else { own.iter().copied().sum::<Option<i64>>().map(|d| d - pushed) };
            }
            let lost_now = regs[sp].is_none() && to_call;
            if lost_to_call[bi] != lost_now {
                lost_to_call[bi] = lost_now;
                changed = true;
            }
            if exit[bi] != Some(regs) {
                exit[bi] = Some(regs);
                changed = true;
            }
            if saves_exit[bi].as_ref() != Some(&saves) {
                saves_exit[bi] = Some(saves);
                changed = true;
            }
        }
        if !changed {
            settled = true;
            break;
        }
    }
    // Every path's moves at once: more room than any one path takes, never less.
    info.dynamic_below = moved_below.iter().sum();
    // What every return leaves as the entry had it. A round that still changed something left
    // the blocks' states half joined, which proves nothing.
    if settled {
        info.kept = intact;
        for &bi in &order {
            if let Terminator::Ret(_) = f.blocks[bi].terminator {
                info.kept &= saves_exit[bi].as_ref().map_or(0, |saves| saves.kept);
            }
        }
    }
    // The lowest stack pointer value itself counts: a push writes below it. The offset at a
    // return, past the return address, is what the function pops.
    for &bi in &order {
        if let Some(Some(k)) = exit[bi].map(|regs| regs[sp]) {
            info.min_offset = info.min_offset.min(k);
            if let Terminator::Ret(_) = f.blocks[bi].terminator {
                info.pops = info.pops.max(k - pushed);
            }
        }
    }
    // A return the analysis reaches with the stack pointer lost (a call through a pointer before
    // it popped what its callee says) still pops what its own instruction says: the `N` of
    // `ret N`. Without it a method that calls a virtual function with an argument and ends in
    // `ret 8` popped nothing by its signature, its universal entry point recorded nothing
    // popped, and the caller that asked what it popped read its own locals eight bytes off. A
    // return that pops no return address (ARM's, MIPS's) pops none of its caller's arguments
    // either: what moves the stack pointer with it (the `addiu sp` in the delay slot of `jr ra`)
    // is the function's own frame.
    if !target.is_64() && pushed != 0 {
        for (bi, block) in f.blocks.iter().enumerate() {
            let unwinding = block.name.starts_with("eh.") && !block.name.starts_with("eh.ok.");
            if matches!(block.terminator, Terminator::Ret(_))
                && !unwinding
                && exit[bi].is_some_and(|regs| regs[sp].is_none())
                && let Some(own) = ret_pops[bi]
            {
                info.pops = info.pops.max(own);
            }
        }
    }
    // What the signature says of every return: the return address popped, and on x86 the bytes
    // of `ret N`.
    let at_return = pushed + if target.is_64() { 0 } else { info.pops.max(0) };
    let mut assumed = |kind: assume::Kind, site: Option<u64>| {
        info.assumptions.push(Assumption { function: f.name.clone(), step: Step::Stack, kind, site, discharged: None });
    };
    for (bi, block) in f.blocks.iter().enumerate() {
        let Some(regs) = exit[bi] else { continue };
        let mut depths = preds.get(&block.id).into_iter().flatten().filter_map(|p| exit[index_of[p]]).filter_map(|regs| regs[sp]);
        if bi != 0
            && let Some(first) = depths.next()
            && depths.any(|k| k != first)
        {
            assumed(assume::Kind::BalancedStack, block.address.or_else(|| block.instrs.iter().find_map(|i| i.address)));
        }
        for (ii, i) in block.instrs.iter().enumerate() {
            if frame_pointers.get(&(bi, ii)).copied().unwrap_or(false) {
                assumed(assume::Kind::FramePointer, i.address);
            }
        }
        if matches!(block.terminator, Terminator::Ret(_)) && regs[sp] != Some(at_return) {
            assumed(assume::Kind::BalancedStack, block.instrs.iter().rev().find_map(|i| i.address).or(block.address));
        }
    }
    // Whether the function's own paths balance. The blocks an exception in flight leaves through
    // (the landing after a call, which returns with the stack as the call left it) are not
    // among them: their returns are the unwinding's, at whatever depth the call was made.
    let unwinds = |b: &ra_asm_ir::Block| b.name.starts_with("eh.") && !b.name.starts_with("eh.ok.");
    let mut balanced = settled;
    let mut kept = intact;
    for (bi, block) in f.blocks.iter().enumerate() {
        if unwinds(block) {
            continue;
        }
        let Some(regs) = exit[bi] else { continue };
        let ways: Vec<Option<i64>> = preds
            .get(&block.id)
            .into_iter()
            .flatten()
            .map(|p| index_of[p])
            .filter(|&pi| !unwinds(&f.blocks[pi]))
            .filter_map(|pi| exit[pi])
            .map(|regs| regs[sp])
            .collect();
        balanced &= bi == 0 || ways.iter().all(|k| k.is_some() && *k == ways[0]);
        if matches!(block.terminator, Terminator::Ret(_)) {
            // The depth at the return is the one its own `ret N` leaves from the entry's: a
            // callee that popped its arguments unseen leaves it short by them.
            balanced &= regs[sp] == Some(at_return) && ret_pops[bi] == Some(at_return - pushed);
            kept &= saves_exit[bi].as_ref().map_or(0, |saves| saves.kept);
        }
    }
    info.balanced = balanced && kept == intact;
    info
}

/// The offset from the entry stack pointer each general register holds at a point, `None` for a
/// register that holds something else or an offset the paths disagree on.
type Regs = [Option<i64>; GPRS];

fn join(a: Regs, b: Regs) -> Regs {
    let mut out = [None; GPRS];
    for (r, offset) in out.iter_mut().enumerate() {
        if a[r] == b[r] {
            *offset = a[r];
        }
    }
    out
}

/// The callee-saved registers that still hold their value from the entry, as a mask by number,
/// and the stack bytes that hold a copy of one: what the prologue saved. Beside them, the
/// registers that hold that value now, intact or reloaded from their save (`kept`), and each
/// save by its offset with the register it is of (`slots`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Saves {
    intact: u64,
    kept: u64,
    bytes: BTreeSet<i64>,
    slots: BTreeMap<i64, u8>,
}

impl Saves {
    fn join(&self, other: &Self) -> Self {
        Self {
            intact: self.intact & other.intact,
            kept: self.kept & other.kept,
            bytes: self.bytes.intersection(&other.bytes).copied().collect(),
            slots: self.slots.iter().filter(|&(at, r)| other.slots.get(at) == Some(r)).map(|(&at, &r)| (at, r)).collect(),
        }
    }
}

fn touch(info: &mut StackInfo, offset: i64, bits: u16) {
    info.min_offset = info.min_offset.min(offset);
    info.max_offset = info.max_offset.max(offset + i64::from(bits.div_ceil(8)));
}
