//! Local simplifications: the identities the lift writes to materialize a constant or to keep a
//! value's type (`or x, 0`, `and x, -1`, `add x, 0`, a cast to the same type), constant folding
//! of integer arithmetic on two constants, and the arithmetic idioms of the compiler read back:
//! a multiply spelled as `lea` sums, a division by a constant through its magic multiply, and a
//! remainder as `x - (x / d) * d`.

use std::collections::HashMap;

use ra_asm_ir::{BinOp, Function, Inst, Operand, Type, ValueId};

/// The code of the processor's divide error, `ra_trap`'s second argument (a zero divisor, or a
/// quotient too large for its register).
const DIVIDE_ERROR: i128 = 4;

/// The branches to a divide error that the lift writes ahead of a division, for a zero divisor
/// and for a quotient its register cannot hold: the host's division of the same width faults on
/// the same operands, so the branch goes on to the division, as the source's `a / b` does. A
/// 32-bit `idiv` whose dividend `cdq` sign-extended overflows for `INT_MIN / -1` alone, which the
/// host's 64-bit division of the extended operands computes rather than faults on.
fn drop_divide_guards(f: &mut Function) -> bool {
    let traps: std::collections::HashSet<ra_asm_ir::BlockId> = f
        .blocks
        .iter()
        .filter(|b| {
            matches!(b.terminator, ra_asm_ir::Terminator::Unreachable)
                && matches!(b.instrs.as_slice(), [i] if matches!(&i.inst, Inst::Call { callee: ra_asm_ir::Callee::Direct(n), args, .. }
                    if n == "ra_trap" && matches!(args.get(1), Some((_, Operand::Int(DIVIDE_ERROR))))))
        })
        .map(|b| b.id)
        .collect();
    if traps.is_empty() {
        return false;
    }
    let mut changed = false;
    for b in &mut f.blocks {
        if let ra_asm_ir::Terminator::CondBr { then, els, .. } = &b.terminator {
            let next = match (traps.contains(then), traps.contains(els)) {
                (true, false) => *els,
                (false, true) => *then,
                _ => continue,
            };
            b.terminator = ra_asm_ir::Terminator::Br(next);
            changed = true;
        }
    }
    changed
}

/// `trunc (ext a op ext b)` to the operands' width, for a division or a remainder whose operands
/// are both extended the way the operation reads them (`sext` for the signed ones, `zext` for the
/// unsigned ones): the same operation at the narrow width.
fn narrow_division(inst: &Inst, defs: &HashMap<ValueId, &Inst>) -> Option<Inst> {
    let Inst::Cast { cast: ra_asm_ir::Cast::Trunc, value: Operand::Local(q), to, .. } = inst else { return None };
    let Some(Inst::Bin { op, lhs, rhs, .. }) = defs.get(q) else { return None };
    let extension = match op {
        BinOp::SDiv | BinOp::SRem => ra_asm_ir::Cast::SExt,
        BinOp::UDiv | BinOp::URem => ra_asm_ir::Cast::ZExt,
        _ => return None,
    };
    let narrow = |o: &Operand| -> Option<Operand> {
        match o {
            Operand::Local(v) => match defs.get(v) {
                Some(Inst::Cast { cast, from, value, .. }) if *cast == extension && from == to => Some(value.clone()),
                _ => None,
            },
            _ => None,
        }
    };
    let (a, b) = (narrow(lhs)?, narrow(rhs)?);
    Some(Inst::Bin { op: *op, ty: to.clone(), lhs: a, rhs: b })
}

/// Runs once; returns whether anything changed.
pub fn run(f: &mut Function) -> bool {
    let guards = drop_divide_guards(f);
    run_rest(f) || guards
}

fn run_rest(f: &mut Function) -> bool {
    let mut map: HashMap<ValueId, Operand> = HashMap::new();
    // The casts each value came through, for the chains the lift writes: a register read widens
    // on the write and narrows on the next read.
    let mut casts: HashMap<ValueId, (ra_asm_ir::Cast, Type, Operand)> = HashMap::new();
    for b in &f.blocks {
        for i in &b.instrs {
            if let (Some(result), Inst::Cast { cast, from, value, .. }) = (i.result, &i.inst) {
                casts.insert(result, (*cast, from.clone(), value.clone()));
            }
        }
    }
    // The add and sub of a constant each value is, to fold chains: `(x - 56) + 52` is `x - 4`.
    let mut offsets: HashMap<ValueId, (Operand, i128)> = HashMap::new();
    let uses = f.use_counts();
    for b in &f.blocks {
        for i in &b.instrs {
            if let (Some(result), Inst::Bin { op: op @ (BinOp::Add | BinOp::Sub), ty: Type::Int(64), lhs, rhs: Operand::Int(c) }) =
                (i.result, &i.inst)
            {
                let c = if *op == BinOp::Add { *c } else { -*c };
                let (base, total) = match lhs {
                    Operand::Local(v) if uses.get(v).copied() == Some(1) => match offsets.get(v) {
                        Some((base, k)) => (base.clone(), k + c),
                        None => (lhs.clone(), c),
                    },
                    _ => (lhs.clone(), c),
                };
                offsets.insert(result, (base, total));
            }
        }
    }
    let mut rewrite: HashMap<ValueId, Inst> = HashMap::new();
    let mut defs: HashMap<ValueId, &Inst> = HashMap::new();
    for b in &f.blocks {
        for i in &b.instrs {
            if let Some(v) = i.result {
                defs.insert(v, &i.inst);
            }
        }
    }
    for b in &f.blocks {
        for i in &b.instrs {
            let Some(result) = i.result else { continue };
            if let Some(replacement) = simplify(&i.inst) {
                map.insert(result, replacement);
                continue;
            }
            // `(x | c) == 0` with a constant `c` that is not zero in the compare's width: never.
            if let Inst::ICmp {
                cond: cond @ (ra_asm_ir::ICond::Eq | ra_asm_ir::ICond::Ne),
                ty: Type::Int(bits),
                lhs: Operand::Local(v),
                rhs: Operand::Int(0),
            } = &i.inst
                && let Some(Inst::Bin { op: BinOp::Or, lhs: a, rhs: b, .. }) = defs.get(v)
                && [a, b].iter().any(|o| matches!(o, Operand::Int(c) if *c & width_mask(*bits) != 0))
            {
                map.insert(result, Operand::Int(i128::from(*cond == ra_asm_ir::ICond::Ne)));
                continue;
            }
            // A 32-bit division the lift widened to its double-width dividend: `trunc (sext a /s
            // sext b)` is `a /s b`, and so for the remainder and for the unsigned pair through
            // `zext`. Both fault where the processor's did (a zero divisor, `INT_MIN / -1`).
            if let Some(narrow) = narrow_division(&i.inst, &defs) {
                rewrite.insert(result, narrow);
                continue;
            }
            // `cdq`: `(zext (x >>s 31) << 32) | zext x` is `sext x`.
            if let Some(x) = sign_extension_idiom(&i.inst, &defs) {
                rewrite.insert(result, Inst::Cast { cast: ra_asm_ir::Cast::SExt, from: Type::I32, value: x, to: Type::I64 });
                continue;
            }
            if let Some((ty, x, c)) = scaled_sum(&i.inst, &defs) {
                rewrite.insert(result, Inst::Bin { op: BinOp::Mul, ty, lhs: x, rhs: Operand::Int(c) });
                continue;
            }
            if let Some((ty, x, d)) = division_idiom(&i.inst, &defs) {
                rewrite.insert(result, Inst::Bin { op: BinOp::UDiv, ty, lhs: x, rhs: Operand::Int(d) });
                continue;
            }
            if let Some((op, ty, x, d)) = remainder_idiom(&i.inst, &defs) {
                rewrite.insert(result, Inst::Bin { op, ty, lhs: x, rhs: Operand::Int(d) });
                continue;
            }
            if let Inst::Bin { op: BinOp::Add | BinOp::Sub, ty: Type::Int(64), lhs: Operand::Local(inner), .. } = &i.inst
                && let Some((base, total)) = offsets.get(&result)
                && offsets.contains_key(inner)
                && uses.get(inner).copied() == Some(1)
            {
                let (op, c) = if *total < 0 { (BinOp::Sub, -*total) } else { (BinOp::Add, *total) };
                rewrite.insert(result, Inst::Bin { op, ty: Type::I64, lhs: base.clone(), rhs: Operand::Int(c) });
            }
            // trunc (zext x: A to B) to A  ==  x, and the same through a sext.
            if let Inst::Cast { cast: ra_asm_ir::Cast::Trunc, value: Operand::Local(v), to, .. } = &i.inst
                && let Some((ra_asm_ir::Cast::ZExt | ra_asm_ir::Cast::SExt, inner_from, inner)) = casts.get(v)
                && inner_from == to
            {
                map.insert(result, inner.clone());
            }
            // A half of a value put together from two is that half.
            if let Some(half) = half_of_pair(&i.inst, &defs) {
                map.insert(result, half);
                continue;
            }
            // zext (zext x) and sext (sext x) are one extension.
            if let Inst::Cast { cast: outer @ (ra_asm_ir::Cast::ZExt | ra_asm_ir::Cast::SExt), value: Operand::Local(v), to, .. } = &i.inst
                && let Some((inner_cast, inner_from, inner)) = casts.get(v)
                && inner_cast == outer
            {
                rewrite.insert(result, Inst::Cast { cast: *outer, from: inner_from.clone(), value: inner.clone(), to: to.clone() });
            }
        }
    }
    // A rewrite to the instruction already there is no change: the fold of an offset whose inner
    // value is defined later in the block order than its use takes that value as its own base, and
    // counted as a change it kept the cleanup's fixpoint from ever being reached.
    rewrite.retain(|v, new| defs.get(v).is_none_or(|old| **old != *new));
    if map.is_empty() && rewrite.is_empty() {
        return false;
    }
    for b in &mut f.blocks {
        b.instrs.retain(|i| !i.result.is_some_and(|v| map.contains_key(&v)));
        for i in &mut b.instrs {
            if let Some(v) = i.result
                && let Some(inst) = rewrite.remove(&v)
            {
                i.inst = inst;
            }
        }
    }
    f.replace_uses(&map);
    true
}

/// Common subexpressions within a block: a pure instruction identical to an earlier one in the
/// same block becomes that one. Within a block the earlier one dominates. Returns whether anything
/// changed.
pub fn cse(f: &mut Function) -> bool {
    let mut map: HashMap<ValueId, Operand> = HashMap::new();
    for b in &f.blocks {
        let mut seen: HashMap<String, ValueId> = HashMap::new();
        for i in &b.instrs {
            let Some(v) = i.result else { continue };
            if i.inst.has_side_effects() || matches!(i.inst, Inst::Alloca { .. } | Inst::Phi { .. } | Inst::Load { .. } | Inst::Call { .. })
            {
                continue;
            }
            let key = format!("{:?}", i.inst);
            match seen.get(&key) {
                Some(&earlier) => {
                    map.insert(v, Operand::Local(earlier));
                }
                None => {
                    seen.insert(key, v);
                }
            }
        }
    }
    if map.is_empty() {
        return false;
    }
    for b in &mut f.blocks {
        b.instrs.retain(|i| !i.result.is_some_and(|v| map.contains_key(&v)));
    }
    f.replace_uses(&map);
    true
}

/// The half of `q = or (shl (zext i64 high), 64), (zext i64 low)` that `trunc q` or
/// `trunc (lshr q, 64)` takes: a 128-bit register read whole for one of its halves.
fn half_of_pair(inst: &Inst, defs: &HashMap<ValueId, &Inst>) -> Option<Operand> {
    let Inst::Cast { cast: ra_asm_ir::Cast::Trunc, from: Type::Int(128), value, to: Type::Int(64) } = inst else { return None };
    let def = |o: &Operand| defs.get(&o.local()?).copied();
    let (pair, upper) = match def(value)? {
        Inst::Bin { op: BinOp::LShr, lhs, rhs: Operand::Int(64), .. } => (lhs, true),
        _ => (value, false),
    };
    let widened = |o: &Operand| match def(o)? {
        Inst::Cast { cast: ra_asm_ir::Cast::ZExt, from: Type::Int(64), value, .. } => Some(value.clone()),
        _ => None,
    };
    let Inst::Bin { op: BinOp::Or, lhs, rhs, .. } = def(pair)? else { return None };
    let Inst::Bin { op: BinOp::Shl, lhs: high, rhs: Operand::Int(64), .. } = def(lhs)? else { return None };
    let (high, low) = (widened(high)?, widened(rhs)?);
    Some(if upper { high } else { low })
}

/// The `x` of `or (shl (zext (ashr i32 x, 31)), 32), (zext i32 x)`: the sign extension that
/// `cdq` or a shift pair writes.
fn sign_extension_idiom(inst: &Inst, defs: &HashMap<ValueId, &Inst>) -> Option<Operand> {
    let Inst::Bin { op: BinOp::Or, ty: Type::Int(64), lhs, rhs } = inst else { return None };
    let def = |o: &Operand| defs.get(&o.local()?).copied();
    let zext32 = |o: &Operand| match def(o)? {
        Inst::Cast { cast: ra_asm_ir::Cast::ZExt, from: Type::Int(32), value, .. } => Some(value.clone()),
        _ => None,
    };
    let high_sign = |o: &Operand| -> Option<Operand> {
        let Inst::Bin { op: BinOp::Shl, lhs, rhs: Operand::Int(32), .. } = def(o)? else { return None };
        let sign = zext32(lhs)?;
        match def(&sign)? {
            Inst::Bin { op: BinOp::AShr, ty: Type::Int(32), lhs, rhs: Operand::Int(31) } => Some(lhs.clone()),
            _ => None,
        }
    };
    for (a, b) in [(lhs, rhs), (rhs, lhs)] {
        if let (Some(x), Some(low)) = (high_sign(a), zext32(b))
            && x == low
        {
            return Some(x);
        }
    }
    None
}

/// The constant mask of an integer type's width.
fn width_mask(bits: u16) -> i128 {
    if bits >= 128 { -1 } else { (1i128 << bits) - 1 }
}

/// The `x * c` a sum of multiples of one value is, as `lea` writes it: `x + x` is `x * 2`,
/// `x + x * 4` is `x * 5`, `(x * 2) * 4` is `x * 8`. Only a sum where both sides scale the same
/// value, or a multiply of one, so that a plain `a + b` stays as written.
fn scaled_sum(inst: &Inst, defs: &HashMap<ValueId, &Inst>) -> Option<(Type, Operand, i128)> {
    let Inst::Bin { op, ty, lhs, rhs } = inst else { return None };
    let Type::Int(bits) = ty else { return None };
    if *bits < 8 {
        return None;
    }
    let factor = |o: &Operand| -> (Operand, i128) {
        match o.local().and_then(|v| defs.get(&v)) {
            Some(Inst::Bin { op: BinOp::Mul, ty: inner, lhs: x, rhs: Operand::Int(c) }) if inner == ty => (x.clone(), *c),
            _ => (o.clone(), 1),
        }
    };
    let (x, c) = match op {
        BinOp::Add => {
            let ((a, ca), (b, cb)) = (factor(lhs), factor(rhs));
            if a != b || a.local().is_none() {
                return None;
            }
            (a, ca.wrapping_add(cb))
        }
        BinOp::Mul => {
            let Operand::Int(c) = rhs else { return None };
            let (a, ca) = factor(lhs);
            if ca == 1 {
                return None;
            }
            (a, ca.wrapping_mul(*c))
        }
        _ => return None,
    };
    Some((ty.clone(), x, c & width_mask(*bits)))
}

/// A value of the form `(x * m) >> shift`, computed without a wrap at any step: `x` of `bits`
/// bits, and the greatest value the expression takes, which the lossless casts are checked by.
struct MulShift {
    x: Operand,
    bits: u16,
    m: u128,
    shift: u16,
    max: u128,
}

/// The multiply-and-shift shape of `inst`, through the widenings, the multiply, the shifts and
/// the narrowings the compiler writes a magic division with.
fn mul_shift(inst: &Inst, defs: &HashMap<ValueId, &Inst>) -> Option<MulShift> {
    let of = |o: &Operand, ty: &Type| -> Option<MulShift> {
        let Type::Int(bits) = ty else { return None };
        let v = o.local()?;
        if let Some(def) = defs.get(&v)
            && let Some(shape) = mul_shift(def, defs)
        {
            return Some(shape);
        }
        (*bits <= 64).then(|| MulShift { x: o.clone(), bits: *bits, m: 1, shift: 0, max: (1u128 << *bits) - 1 })
    };
    let fits = |max: u128, bits: u16| bits >= 128 || max < (1u128 << bits);
    match inst {
        Inst::Cast { cast: ra_asm_ir::Cast::ZExt, from, value, .. } => of(value, from),
        Inst::Cast { cast: ra_asm_ir::Cast::SExt, from: from @ Type::Int(b), value, .. } => of(value, from).filter(|s| fits(s.max, b - 1)),
        Inst::Cast { cast: ra_asm_ir::Cast::Trunc, from, value, to: Type::Int(t) } => of(value, from).filter(|s| fits(s.max, *t)),
        Inst::Bin { op: BinOp::Mul, ty: ty @ Type::Int(t), lhs, rhs: Operand::Int(c) } => {
            let s = of(lhs, ty)?;
            if s.m != 1 || s.shift != 0 {
                return None;
            }
            let m = (*c & width_mask(*t)) as u128;
            let max = s.max.checked_mul(m).filter(|max| fits(*max, *t))?;
            Some(MulShift { m, max, ..s })
        }
        Inst::Bin { op: BinOp::LShr, ty, lhs, rhs: Operand::Int(k) } => {
            let s = of(lhs, ty)?;
            let k = u16::try_from(*k).ok().filter(|k| s.m != 1 && *k < 128)?;
            Some(MulShift { shift: s.shift + k, max: s.max >> k, ..s })
        }
        _ => None,
    }
}

/// The `x / d` a magic multiply computes: `(x * m) >> shift` is `x / d` for every `x` of the
/// width when `m * d` exceeds `2^shift` by an `e` with `e * (2^bits - 1) < 2^shift`, and `d` is
/// the only candidate, `2^shift / m` rounded up.
fn division_idiom(inst: &Inst, defs: &HashMap<ValueId, &Inst>) -> Option<(Type, Operand, i128)> {
    let s = mul_shift(inst, defs)?;
    if s.m <= 1 || s.shift == 0 || s.shift >= 120 || inst.result_type() != Type::Int(s.bits) {
        return None;
    }
    let two = 1u128 << s.shift;
    let d = two.div_ceil(s.m);
    if d < 2 {
        return None;
    }
    let e = s.m.checked_mul(d)? - two;
    let largest = (1u128 << s.bits) - 1;
    if e.checked_mul(largest)? >= two {
        return None;
    }
    Some((Type::Int(s.bits), s.x, d as i128))
}

/// The `x % d` of `x - (x / d) * d`, unsigned or signed as the division is.
fn remainder_idiom(inst: &Inst, defs: &HashMap<ValueId, &Inst>) -> Option<(BinOp, Type, Operand, i128)> {
    let Inst::Bin { op: BinOp::Sub, ty, lhs: x, rhs } = inst else { return None };
    let Some(Inst::Bin { op: BinOp::Mul, ty: product_ty, lhs: q, rhs: Operand::Int(d) }) = rhs.local().and_then(|v| defs.get(&v)) else {
        return None;
    };
    let Some(Inst::Bin { op: div @ (BinOp::UDiv | BinOp::SDiv), ty: div_ty, lhs: dividend, rhs: Operand::Int(d2) }) =
        q.local().and_then(|v| defs.get(&v))
    else {
        return None;
    };
    let Type::Int(bits) = ty else { return None };
    if product_ty != ty || div_ty != ty || dividend != x || (d & width_mask(*bits)) != (d2 & width_mask(*bits)) {
        return None;
    }
    let op = if *div == BinOp::UDiv { BinOp::URem } else { BinOp::SRem };
    Some((op, ty.clone(), x.clone(), *d))
}

/// The value an instruction equals, when it equals one of its operands or a constant.
fn simplify(inst: &Inst) -> Option<Operand> {
    match inst {
        Inst::Bin { op, ty, lhs, rhs } => {
            let bits = match ty {
                Type::Int(n) => *n,
                _ => return None,
            };
            let mask = if bits >= 128 { -1i128 } else { (1i128 << bits) - 1 };
            let all_ones = |o: &Operand| matches!(o, Operand::Int(v) if (*v & mask) == mask);
            let zero = |o: &Operand| matches!(o, Operand::Int(0));
            match op {
                BinOp::And | BinOp::Or if lhs == rhs => return Some(lhs.clone()),
                BinOp::Xor | BinOp::Sub if lhs == rhs => return Some(Operand::Int(0)),
                BinOp::Or | BinOp::Xor | BinOp::Add | BinOp::Shl | BinOp::LShr | BinOp::AShr | BinOp::Sub if zero(rhs) => {
                    return Some(lhs.clone());
                }
                BinOp::Or | BinOp::Xor | BinOp::Add if zero(lhs) => return Some(rhs.clone()),
                BinOp::And if all_ones(rhs) => return Some(lhs.clone()),
                BinOp::And if all_ones(lhs) => return Some(rhs.clone()),
                BinOp::And if zero(lhs) || zero(rhs) => return Some(Operand::Int(0)),
                BinOp::Mul if matches!(rhs, Operand::Int(1)) => return Some(lhs.clone()),
                _ => {}
            }
            // Two constants: fold, keeping the result in the type's width.
            if let (Operand::Int(a), Operand::Int(b)) = (lhs, rhs) {
                let (a, b) = (*a & mask, *b & mask);
                let shift = 128 - u32::from(bits);
                let signed = |v: i128| (v << shift) >> shift;
                let folded = match op {
                    BinOp::Add => Some(a.wrapping_add(b)),
                    BinOp::Sub => Some(a.wrapping_sub(b)),
                    BinOp::Mul => Some(a.wrapping_mul(b)),
                    BinOp::And => Some(a & b),
                    BinOp::Or => Some(a | b),
                    BinOp::Xor => Some(a ^ b),
                    BinOp::Shl if b < i128::from(bits) => Some(a << b),
                    BinOp::LShr if b < i128::from(bits) => Some(a >> b),
                    BinOp::AShr if b < i128::from(bits) => Some(signed(a) >> b),
                    _ => None,
                };
                return folded.map(|v| Operand::Int(v & mask));
            }
            None
        }
        // A value against itself: `sbb r, r` and its kin compare a value with itself for a borrow
        // that cannot happen.
        Inst::ICmp { cond, lhs, rhs, .. } if lhs == rhs => {
            use ra_asm_ir::ICond::{Eq, Sge, Sle, Uge, Ule};
            Some(Operand::Int(i128::from(matches!(cond, Eq | Uge | Ule | Sge | Sle))))
        }
        Inst::Cast { from, value, to, .. } if from == to => Some(value.clone()),
        Inst::Cast { cast, from: Type::Int(from), value: Operand::Int(v), to: Type::Int(to) } => {
            let from_mask = if *from >= 128 { -1i128 } else { (1i128 << from) - 1 };
            let to_mask = if *to >= 128 { -1i128 } else { (1i128 << to) - 1 };
            let v = *v & from_mask;
            let shift = 128 - u32::from(*from);
            match cast {
                ra_asm_ir::Cast::ZExt | ra_asm_ir::Cast::Trunc => Some(Operand::Int(v & to_mask)),
                ra_asm_ir::Cast::SExt => Some(Operand::Int(((v << shift) >> shift) & to_mask)),
                _ => None,
            }
        }
        Inst::Select { cond: Operand::Int(c), then, els, .. } => Some(if *c & 1 == 1 { then.clone() } else { els.clone() }),
        Inst::Select { then, els, .. } if then == els => Some(then.clone()),
        _ => None,
    }
}
