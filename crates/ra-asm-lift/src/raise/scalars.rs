//! The registers the promotion leaves in memory, as locals of their own.
//!
//! The vector registers of a raised function live in an array of 128-bit slots. On MIPS a slot is
//! a single of the FPU, which the code reads as a float in one place and as a word in the next:
//! [`vectors`] gives each such slot a word of its own. The PlayStation 2's upper halves, its
//! second `hi` and `lo` and its FPU's accumulator stay in the machine's state: [`fields`] gives
//! each of them a local. Both leave plain `alloca`s, which [`super::locals`] makes values of.

use std::collections::{HashMap, HashSet};

use ra_asm_ir::{Callee, Cast, Function, Inst, Instruction, Operand, Type, ValueId};

use super::Slot;
use crate::state::MIPS_UPPER;

/// Splits the vector array of `f` into a word for each slot that holds no more than one.
/// `arguments` are the slots a call takes its float arguments in.
pub fn vectors(f: &mut Function, arguments: &[Slot]) {
    let Some(array) = f.blocks.first().and_then(|entry| {
        entry.instrs.iter().find_map(|i| match (&i.inst, i.result) {
            (Inst::Alloca { ty: Type::Array(_, of), .. }, Some(v)) if **of == Type::I128 && f.value_name(v) == "xmm" => Some(v),
            _ => None,
        })
    }) else {
        return;
    };
    let mut pointers: HashMap<ValueId, i128> = HashMap::new();
    let mut whole: HashSet<i128> = HashSet::new();
    for i in f.blocks.iter().flat_map(|b| &b.instrs) {
        match (&i.inst, i.result) {
            (Inst::Gep { ptr: Operand::Local(p), indices, .. }, Some(v)) if *p == array => match indices.as_slice() {
                [(_, Operand::Int(0)), (_, Operand::Int(n))] => {
                    pointers.insert(v, *n);
                }
                _ => return,
            },
            (inst, _) if inst.uses().contains(&array) => return,
            _ => {}
        }
    }
    let word = |ty: &Type| matches!(ty, Type::Int(32) | Type::Float);
    for b in &f.blocks {
        for i in &b.instrs {
            match &i.inst {
                Inst::Load { ptr: Operand::Local(p), ty, .. } if pointers.contains_key(p) && word(ty) => {}
                // The slot cleared around the single it is given.
                Inst::Store { ptr: Operand::Local(p), ty: Type::Int(128), value: Operand::Int(0), .. } if pointers.contains_key(p) => {}
                Inst::Store { ptr: Operand::Local(p), ty, value, .. }
                    if pointers.contains_key(p) && word(ty) && value.local().is_none_or(|v| !pointers.contains_key(&v)) => {}
                inst => whole.extend(inst.uses().iter().filter_map(|v| pointers.get(v))),
            }
        }
        whole.extend(b.terminator.uses().iter().filter_map(|v| pointers.get(v)));
    }
    pointers.retain(|_, n| !whole.contains(n));
    let slots: HashMap<ValueId, (i128, Type)> = pointers.into_iter().map(|(v, n)| (v, (n, Type::I32))).collect();
    let locals = split(f, &slots, "f");
    pointer_calls(f, &locals, arguments);
    // A call leaves nothing in the registers its float arguments go in. Kept over one, every
    // function that calls two others it knows nothing of saved and handed on all eight.
    let mut lost: Vec<ValueId> =
        arguments.iter().filter_map(|slot| if let Slot::Xmm(n) = slot { locals.get(&i128::from(*n)).copied() } else { None }).collect();
    lost.sort_unstable();
    if lost.is_empty() {
        return;
    }
    for b in &mut f.blocks {
        let instrs = std::mem::take(&mut b.instrs);
        for i in instrs {
            let call = matches!(&i.inst, Inst::Call { callee, .. }
                if !matches!(callee, Callee::Direct(name) if name.starts_with("llvm.") || name.starts_with("ra_")));
            b.instrs.push(i);
            if call {
                b.instrs.extend(lost.iter().map(|&p| Instruction {
                    result: None,
                    inst: Inst::Store { ty: Type::I32, value: Operand::Undef, ptr: Operand::Local(p), align: 4, volatile: false },
                    address: None,
                }));
            }
        }
    }
}

/// The floats of the calls through a pointer, which the promotion gives their integers alone: a
/// call takes what the registers of `arguments` hold, up to the last the function has a local of,
/// and one after which `$f0` is read before it is written returns a float, unless something works
/// with the integer it returns: `$f0` may only be what the function leaves there at its end.
fn pointer_calls(f: &mut Function, locals: &HashMap<i128, ValueId>, arguments: &[Slot]) {
    let taken: Vec<Option<ValueId>> =
        arguments.iter().map(|slot| if let Slot::Xmm(n) = slot { locals.get(&i128::from(*n)).copied() } else { None }).collect();
    let count = taken.iter().rposition(Option::is_some).map_or(0, |last| last + 1);
    let returned = locals.get(&0).copied();
    // Whether the block reads the result before anything writes it: a call does too.
    let reads = |instrs: &[Instruction]| {
        instrs.iter().find_map(|i| match &i.inst {
            Inst::Load { ptr: Operand::Local(p), .. } if Some(*p) == returned => Some(true),
            Inst::Store { ptr: Operand::Local(p), .. } if Some(*p) == returned => Some(false),
            Inst::Call { callee: Callee::Indirect(_), .. } => Some(false),
            Inst::Call { callee: Callee::Direct(name), .. } if name.starts_with("F_") => Some(false),
            _ => None,
        })
    };
    let index: HashMap<_, usize> = f.blocks.iter().enumerate().map(|(n, b)| (b.id, n)).collect();
    let next: Vec<Vec<usize>> = f.blocks.iter().map(|b| b.terminator.successors().iter().map(|s| index[s]).collect()).collect();
    let own: Vec<Option<bool>> = f.blocks.iter().map(|b| reads(&b.instrs)).collect();
    let mut live: Vec<bool> = own.iter().map(|o| *o == Some(true)).collect();
    loop {
        let mut changed = false;
        for n in (0..live.len()).rev() {
            if !live[n] && own[n].is_none() && next[n].iter().any(|s| live[*s]) {
                live[n] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let worked = worked_with(f);
    let mut nothing = HashMap::new();
    for bi in 0..f.blocks.len() {
        let instrs = std::mem::take(&mut f.blocks[bi].instrs);
        let floats: Vec<bool> = (0..instrs.len())
            .map(|n| {
                matches!(instrs[n].inst, Inst::Call { callee: Callee::Indirect(_), .. })
                    && instrs[n].result.is_none_or(|v| !worked.contains(&v))
                    && reads(&instrs[n + 1..]).unwrap_or_else(|| next[bi].iter().any(|s| live[*s]))
            })
            .collect();
        let mut out = Vec::with_capacity(instrs.len());
        for (mut i, float) in instrs.into_iter().zip(floats) {
            let Inst::Call { fn_ty, callee: Callee::Indirect(_), args, .. } = &mut i.inst else {
                out.push(i);
                continue;
            };
            for slot in &taken[..count] {
                let value = slot.map_or(Operand::Undef, |p| {
                    let bits = f.new_value("bits", Type::I32);
                    let load = Inst::Load { ty: Type::I32, ptr: Operand::Local(p), align: 4, volatile: false };
                    out.push(Instruction { result: Some(bits), inst: load, address: i.address });
                    let value = f.new_value("farg", Type::Float);
                    let cast = Inst::Cast { cast: Cast::Bitcast, from: Type::I32, value: Operand::Local(bits), to: Type::Float };
                    out.push(Instruction { result: Some(value), inst: cast, address: i.address });
                    Operand::Local(value)
                });
                fn_ty.params.push(Type::Float);
                args.push((Type::Float, value));
            }
            let (Some(to), true) = (returned, float) else {
                out.push(i);
                continue;
            };
            fn_ty.ret = Type::Float;
            if let Some(integer) = i.result {
                nothing.insert(integer, Operand::Undef);
            }
            let result = f.new_value("ret", Type::Float);
            let address = i.address;
            out.push(Instruction { result: Some(result), ..i });
            let bits = f.new_value("bits", Type::I32);
            let cast = Inst::Cast { cast: Cast::Bitcast, from: Type::Float, value: Operand::Local(result), to: Type::I32 };
            out.push(Instruction { result: Some(bits), inst: cast, address });
            let store = Inst::Store { ty: Type::I32, value: Operand::Local(bits), ptr: Operand::Local(to), align: 4, volatile: false };
            out.push(Instruction { result: None, inst: store, address });
        }
        f.blocks[bi].instrs = out;
    }
    if !nothing.is_empty() {
        f.replace_uses(&nothing);
    }
}

/// The results of the calls through a pointer that something is done with. One that is only handed
/// on, by a return or a phi that brings it together with others, may be what `$v0` happened to
/// hold; a phi of nothing else, as a register kept over a branch has, is the result itself.
fn worked_with(f: &Function) -> HashSet<ValueId> {
    let calls = || {
        f.blocks.iter().flat_map(|b| &b.instrs).filter_map(|i| match &i.inst {
            Inst::Call { callee: Callee::Indirect(_), .. } => i.result,
            _ => None,
        })
    };
    let mut users: HashMap<ValueId, Vec<&Instruction>> = HashMap::new();
    if calls().next().is_some() {
        for i in f.blocks.iter().flat_map(|b| &b.instrs) {
            for v in i.inst.uses() {
                users.entry(v).or_default().push(i);
            }
        }
    }
    let used = |v: &ValueId| users.get(v).into_iter().flatten().copied();
    let hands_on = |i: &Instruction| matches!(i.inst, Inst::Phi { .. } | Inst::Cast { .. });
    let is_result = |call: &ValueId| {
        let mut same: HashMap<ValueId, &Inst> = HashMap::new();
        let mut work = vec![*call];
        while let Some(v) = work.pop() {
            for i in used(&v).filter(|i| hands_on(i)) {
                if let Some(to) = i.result
                    && same.insert(to, &i.inst).is_none()
                {
                    work.push(to);
                }
            }
        }
        // Without those another value comes to, and without what is only theirs.
        loop {
            let other = |o: &&Operand| !matches!(o, Operand::Undef) && o.local().is_none_or(|v| v != *call && !same.contains_key(&v));
            let mixed: Vec<ValueId> = same.iter().filter(|(_, inst)| inst.operands().iter().any(other)).map(|(v, _)| *v).collect();
            if mixed.is_empty() {
                break;
            }
            same.retain(|v, _| !mixed.contains(v));
        }
        std::iter::once(call).chain(same.keys()).any(|v| used(v).any(|i| !hands_on(i)))
    };
    calls().filter(is_result).collect()
}

/// The registers of `f` that [`vectors`] split, as values. A word that nothing set is nothing as a
/// float too: each use says so for itself, where one value for all of them would be moved to each.
pub fn values(f: &mut Function) {
    super::locals::run(f);
    let nothing: HashMap<ValueId, Operand> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instrs)
        .filter(|i| matches!(&i.inst, Inst::Cast { cast: Cast::Bitcast, value: Operand::Undef, .. }))
        .filter_map(|i| Some((i.result?, Operand::Undef)))
        .collect();
    if !nothing.is_empty() {
        f.replace_uses(&nothing);
    }
}

/// The singles of `f` as floats, where they were the words of their bits: what a float's bits are
/// taken of, the FPU's arithmetic gives, or a load brings that only such arithmetic and calls use,
/// and what the ways of a block bring together of those. The arithmetic goes on taking the bits.
/// As words they went through the integer registers between one use and the next.
pub fn floats(f: &mut Function) {
    let mut defs: HashMap<ValueId, &Inst> = HashMap::new();
    // Of each word: whether something uses it as a float, as anything else, and the phis it goes to.
    let mut as_float: HashSet<ValueId> = HashSet::new();
    let mut otherwise: HashSet<ValueId> = HashSet::new();
    let mut joined: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
    for b in &f.blocks {
        for i in &b.instrs {
            if let Some(v) = i.result {
                defs.insert(v, &i.inst);
            }
            match &i.inst {
                Inst::Cast { cast: Cast::Bitcast, from: Type::Int(32), value: Operand::Local(v), to: Type::Float } => {
                    as_float.insert(*v);
                }
                Inst::Call { callee: Callee::Direct(name), args, .. } if name.starts_with("ra_f32_ftz_") => {
                    as_float.extend(args.iter().filter_map(|(_, o)| o.local()));
                }
                Inst::Store { ty: Type::Int(32), value: Operand::Local(v), ptr, .. } if ptr.local() != Some(*v) => {}
                Inst::Phi { ty: Type::Int(32), incoming } => {
                    let phi = i.result.expect("a phi has a value");
                    for v in incoming.iter().filter_map(|(o, _)| o.local()) {
                        joined.entry(v).or_default().push(phi);
                    }
                }
                inst => otherwise.extend(inst.uses()),
            }
        }
        otherwise.extend(b.terminator.uses());
    }
    let arithmetic = |inst: &Inst| {
        matches!(inst, Inst::Call { callee: Callee::Direct(name), .. }
            if matches!(name.strip_prefix("ra_f32_ftz_"), Some("add" | "sub" | "mul" | "div" | "rsqrt" | "sqrt" | "cvt_s_w")))
    };
    let taken = |inst: &Inst| matches!(inst, Inst::Cast { cast: Cast::Bitcast, from: Type::Float, to: Type::Int(32), .. });
    let mut singles: HashSet<ValueId> = defs
        .iter()
        .filter(|(v, inst)| match inst {
            Inst::Load { ty: Type::Int(32), volatile: false, .. } | Inst::Phi { ty: Type::Int(32), .. } => !otherwise.contains(v),
            inst => arithmetic(inst) || taken(inst),
        })
        .map(|(v, _)| *v)
        .collect();
    // A number the float type writes and reads back as it is.
    let number = |c: i128| {
        let x = f32::from_bits(c as u32);
        (x.is_normal() || x == 0.0).then_some(f64::from(x))
    };
    let stays = |o: &Operand, singles: &HashSet<ValueId>| match o {
        Operand::Local(v) => singles.contains(v),
        Operand::Int(c) => number(*c).is_some(),
        Operand::Undef => true,
        _ => false,
    };
    loop {
        let out: Vec<ValueId> = singles
            .iter()
            .filter(|v| {
                let phis = joined.get(v).is_none_or(|phis| phis.iter().all(|p| singles.contains(p)));
                match defs[v] {
                    Inst::Load { .. } => !phis,
                    Inst::Phi { incoming, .. } => !phis || !incoming.iter().all(|(o, _)| stays(o, &singles)),
                    _ => false,
                }
            })
            .copied()
            .collect();
        if out.is_empty() {
            break;
        }
        for v in out {
            singles.remove(&v);
        }
    }
    // A word that only goes from place to place is no float.
    let mut known: HashSet<ValueId> =
        singles.iter().filter(|v| as_float.contains(v) || arithmetic(defs[v]) || taken(defs[v])).copied().collect();
    let mut work: Vec<ValueId> = known.iter().copied().collect();
    while let Some(v) = work.pop() {
        let sources =
            if let Inst::Phi { incoming, .. } = defs[&v] { incoming.iter().filter_map(|(o, _)| o.local()).collect() } else { vec![] };
        for other in joined.get(&v).into_iter().flatten().copied().chain(sources) {
            if singles.contains(&other) && known.insert(other) {
                work.push(other);
            }
        }
    }
    let mut order: Vec<ValueId> = known.into_iter().collect();
    order.sort_unstable();
    let sources: HashMap<ValueId, Operand> =
        order.iter().filter_map(|v| if let Inst::Cast { value, .. } = defs[v] { Some((*v, value.clone())) } else { None }).collect();
    if order.is_empty() {
        return;
    }
    let mut float: HashMap<ValueId, Operand> = HashMap::new();
    for v in order {
        let source = sources.get(&v).cloned();
        float.insert(v, source.unwrap_or_else(|| Operand::Local(f.new_value("single", Type::Float))));
    }
    let same = |from: Type, value: Operand, to: Type| Inst::Cast { cast: Cast::Bitcast, from, value, to };
    let mut nothing = HashMap::new();
    for b in &mut f.blocks {
        let mut out = Vec::with_capacity(b.instrs.len());
        let mut after_phis = Vec::new();
        for mut i in std::mem::take(&mut b.instrs) {
            if !matches!(i.inst, Inst::Phi { .. }) {
                out.append(&mut after_phis);
            }
            let made = i.result.and_then(|v| Some((v, float.get(&v)?.clone())));
            match (&mut i.inst, made) {
                (Inst::Load { ty, .. }, Some((v, single))) => {
                    *ty = Type::Float;
                    i.result = single.local();
                    let address = i.address;
                    out.push(i);
                    out.push(Instruction { result: Some(v), inst: same(Type::Float, single, Type::I32), address });
                }
                (Inst::Phi { ty, incoming }, Some((v, single))) => {
                    *ty = Type::Float;
                    for (o, _) in incoming {
                        *o = match o {
                            Operand::Local(v) => float[v].clone(),
                            Operand::Int(c) => Operand::Float(number(*c).expect("a number")),
                            _ => Operand::Undef,
                        };
                    }
                    i.result = single.local();
                    let address = i.address;
                    out.push(i);
                    after_phis.push(Instruction { result: Some(v), inst: same(Type::Float, single, Type::I32), address });
                }
                (Inst::Call { .. }, Some((v, single))) => {
                    let address = i.address;
                    out.push(i);
                    out.push(Instruction { result: single.local(), inst: same(Type::I32, Operand::Local(v), Type::Float), address });
                }
                (Inst::Store { ty, value, .. }, _) if *ty == Type::I32 && value.local().is_some_and(|v| float.contains_key(&v)) => {
                    *value = float[&value.local().expect("a value")].clone();
                    *ty = Type::Float;
                    out.push(i);
                }
                (Inst::Cast { cast: Cast::Bitcast, value: Operand::Local(v), to: Type::Float, .. }, _) if float.contains_key(v) => {
                    nothing.insert(i.result.expect("a cast has a value"), float[v].clone());
                }
                _ => out.push(i),
            }
        }
        out.append(&mut after_phis);
        b.instrs = out;
    }
    f.replace_uses(&nothing);
}

/// Gives each field of the machine's state `f` still reads or writes a local. What a field holds
/// at the entry and after a call is the state's own, read there: where nothing of the function
/// needs it those reads go with the dead code, and where one stays the function takes a value no
/// parameter of it says, and still names the state.
pub fn fields(f: &mut Function) {
    let params: HashSet<ValueId> = f.params.iter().copied().collect();
    let mut pointers: HashMap<ValueId, (i128, i128)> = HashMap::new();
    let mut geps: HashMap<(i128, i128), Inst> = HashMap::new();
    for i in f.blocks.iter().flat_map(|b| &b.instrs) {
        let (Inst::Gep { ptr: Operand::Local(p), indices, .. }, Some(v)) = (&i.inst, i.result) else { continue };
        if params.contains(p) || f.value_name(*p) != "state" {
            continue;
        }
        let key = match indices.as_slice() {
            [_, (_, Operand::Int(field))] => (*field, 0),
            [_, (_, Operand::Int(field)), (_, Operand::Int(n))] => (*field, *n),
            _ => continue,
        };
        pointers.insert(v, key);
        geps.entry(key).or_insert_with(|| i.inst.clone());
    }
    // The type each field is read and written at; one used in any other way keeps the state.
    let mut types: HashMap<(i128, i128), Option<Type>> = HashMap::new();
    for b in &f.blocks {
        for i in &b.instrs {
            let mut at = |p: &ValueId, ty: Option<&Type>| {
                if let Some(key) = pointers.get(p) {
                    let seen = types.entry(*key).or_insert_with(|| ty.cloned());
                    if seen.as_ref() != ty {
                        *seen = None;
                    }
                }
            };
            match &i.inst {
                Inst::Load { ptr: Operand::Local(p), ty, .. } => at(p, Some(ty)),
                Inst::Store { ptr: Operand::Local(p), ty, value, .. } => {
                    at(p, Some(ty));
                    if let Some(v) = value.local() {
                        at(&v, None);
                    }
                }
                inst => inst.uses().iter().for_each(|v| at(v, None)),
            }
        }
    }
    let slots: HashMap<ValueId, ((i128, i128), Type)> =
        pointers.into_iter().filter_map(|(v, key)| Some((v, (key, types.get(&key)?.clone()?)))).collect();
    let locals = split(f, &slots, "state");
    let mut locals: Vec<_> = locals.into_iter().collect();
    locals.sort_by_key(|(key, _)| *key);
    let types: HashMap<(i128, i128), Type> = slots.into_values().collect();
    for bi in 0..f.blocks.len() {
        let instrs = std::mem::take(&mut f.blocks[bi].instrs);
        let mut out = Vec::with_capacity(instrs.len());
        // After the locals themselves, which stand first in the entry.
        let entry = (bi == 0).then(|| instrs.iter().take_while(|i| matches!(i.inst, Inst::Alloca { .. })).count());
        for (n, i) in instrs.into_iter().enumerate() {
            if entry == Some(n) {
                read_state(f, &locals, &geps, &types, false, &mut out);
            }
            // The runtime's own functions, the FPU's arithmetic among them, have no state to change.
            let call = matches!(&i.inst, Inst::Call { callee, .. }
                if !matches!(callee, Callee::Direct(name) if name.starts_with("llvm.") || name.starts_with("ra_")));
            out.push(i);
            if call {
                read_state(f, &locals, &geps, &types, true, &mut out);
            }
        }
        f.blocks[bi].instrs = out;
    }
}

/// The state's own value into each local: all of them, or those a call does not keep.
fn read_state(
    f: &mut Function,
    locals: &[((i128, i128), ValueId)],
    geps: &HashMap<(i128, i128), Inst>,
    types: &HashMap<(i128, i128), Type>,
    after_call: bool,
    out: &mut Vec<Instruction>,
) {
    for (key, local) in locals {
        // The upper halves of `s0` to `s7`, `gp`, `sp` and `s8`, which a callee saves with the rest.
        if after_call && key.0 == i128::from(MIPS_UPPER) && matches!(key.1, 16..=23 | 28..=30) {
            continue;
        }
        let ty = types[key].clone();
        let p = f.new_value("state.p", Type::Ptr);
        let v = f.new_value("state.v", ty.clone());
        let align = ty.size(8).unwrap_or(8) as u32;
        out.push(Instruction { result: Some(p), inst: geps[key].clone(), address: None });
        out.push(Instruction {
            result: Some(v),
            inst: Inst::Load { ty: ty.clone(), ptr: Operand::Local(p), align, volatile: false },
            address: None,
        });
        out.push(Instruction {
            result: None,
            inst: Inst::Store { ty, value: Operand::Local(v), ptr: Operand::Local(*local), align, volatile: false },
            address: None,
        });
    }
}

/// Gives each slot a pointer of `slots` stands for an `alloca` of its type, and makes the loads
/// and stores through the pointer that type's.
fn split<K: Copy + Eq + std::hash::Hash + Ord>(f: &mut Function, slots: &HashMap<ValueId, (K, Type)>, name: &str) -> HashMap<K, ValueId> {
    let mut keys: Vec<(K, Type)> = slots.values().cloned().collect();
    keys.sort_by_key(|(key, _)| *key);
    keys.dedup_by_key(|(key, _)| *key);
    let mut locals = HashMap::new();
    let mut entry = Vec::new();
    for (key, ty) in keys {
        let v = f.new_value(name, Type::Ptr);
        let align = ty.size(8).unwrap_or(8) as u32;
        entry.push(Instruction { result: Some(v), inst: Inst::Alloca { ty, align }, address: None });
        locals.insert(key, v);
    }
    if locals.is_empty() {
        return locals;
    }
    for bi in 0..f.blocks.len() {
        let instrs = std::mem::take(&mut f.blocks[bi].instrs);
        let mut out = Vec::with_capacity(instrs.len());
        for i in instrs {
            if i.result.is_some_and(|v| slots.contains_key(&v)) {
                continue;
            }
            let local = |p: &Operand| p.local().and_then(|p| slots.get(&p)).map(|(key, ty)| (Operand::Local(locals[key]), ty.clone()));
            match &i.inst {
                Inst::Load { ptr, ty, align, .. } if local(ptr).is_some() => {
                    let (ptr, own) = local(ptr).expect("a slot's pointer");
                    if *ty == own {
                        out.push(Instruction { inst: Inst::Load { ty: own, ptr, align: *align, volatile: false }, ..i });
                        continue;
                    }
                    let bits = f.new_value("bits", own.clone());
                    let inst = Inst::Load { ty: own.clone(), ptr, align: 4, volatile: false };
                    out.push(Instruction { result: Some(bits), inst, address: i.address });
                    let inst = Inst::Cast { cast: Cast::Bitcast, from: own, value: Operand::Local(bits), to: ty.clone() };
                    out.push(Instruction { inst, ..i });
                }
                Inst::Store { ptr, ty, value, align, .. } if local(ptr).is_some() => {
                    let (ptr, own) = local(ptr).expect("a slot's pointer");
                    let value = if *ty == own || matches!(value, Operand::Int(0)) {
                        value.clone()
                    } else {
                        let bits = f.new_value("bits", own.clone());
                        let inst = Inst::Cast { cast: Cast::Bitcast, from: ty.clone(), value: value.clone(), to: own.clone() };
                        out.push(Instruction { result: Some(bits), inst, address: i.address });
                        Operand::Local(bits)
                    };
                    out.push(Instruction { inst: Inst::Store { ty: own, value, ptr, align: *align, volatile: false }, ..i });
                }
                _ => out.push(i),
            }
        }
        f.blocks[bi].instrs = out;
    }
    f.blocks[0].instrs.splice(0..0, entry);
    locals
}
