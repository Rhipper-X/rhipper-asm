//! A function of the IR to the legalized form: 64-bit integers as two registers, narrow
//! integers widened where their upper bits are read, addresses as arithmetic, what the
//! processor lacks as calls of the runtime's helpers, and the phis as moves on the edges.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use crate::Error;
use crate::ir::{self, Attrs, BinOp, CastOp, Const, FPred, Function, IPred, InstKind, Module, Type, Value};
use crate::lir::{AbiVal, B, Block, Callee, Class, Cond, Conv, FOp, Func, Inst, Mem, Op, Rhs, Term, V, remove_dead, sequence};
use crate::target::Caps;

/// A value of the IR as registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Val {
    I(V),
    /// The low half and the high half.
    Pair(V, V),
    F(V),
    D(V),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    I,
    Pair,
    F,
    D,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ext {
    Any,
    Zero,
    Sign,
}

/// A name as the assembler takes one: a character it does not take becomes `$` and its code.
pub(crate) fn mangle(name: &str) -> String {
    let mut out = String::new();
    for (n, c) in name.chars().enumerate() {
        let plain = c.is_ascii_alphabetic() || c == '_' || c == '.' || (n > 0 && (c.is_ascii_digit() || c == '$'));
        if plain && c != '$' {
            out.push(c);
        } else {
            write!(out, "${:02x}", c as u32).expect("a string takes what is written to it");
        }
    }
    out
}

struct Lower<'a> {
    module: &'a Module,
    function: &'a Function,
    caps: Caps,
    func: Func,
    /// The block being written and the line of the instruction being lowered.
    cur: B,
    line: u32,
    vals: Vec<Option<Val>>,
    /// Where each local is defined: its block and its place there.
    defs: Vec<Option<(usize, usize)>>,
    uses: Vec<u32>,
    /// The registers known to hold zero or one.
    flags: HashSet<V>,
    /// The registers known to hold zero.
    zeros: HashSet<V>,
    /// The high half of a sign-extended value, and the low half it extends.
    extended: HashMap<V, V>,
    /// The comparisons a branch of their own block reads and nothing else does.
    fused: HashSet<u32>,
    /// The blocks made while lowering each block of the IR, the block itself first.
    groups: Vec<Vec<B>>,
}

type Res<T> = Result<T, Error>;

fn width(ty: &Type) -> u32 {
    match ty {
        Type::Int(bits) => *bits,
        _ => 32,
    }
}

impl Lower<'_> {
    fn err<T>(&self, message: impl Into<String>) -> Res<T> {
        Err(Error::at(self.line, message))
    }

    fn sized<T>(&self, result: Result<T, String>) -> Res<T> {
        result.map_err(|message| Error::at(self.line, message))
    }

    fn push(&mut self, inst: Inst) {
        self.func.blocks[self.cur].insts.push(inst);
    }

    fn fresh(&mut self) -> V {
        self.func.fresh(Class::I)
    }

    fn shape(&self, ty: &Type) -> Res<Shape> {
        match ty {
            Type::Int(1..=32) | Type::Ptr => Ok(Shape::I),
            Type::Int(64) => Ok(Shape::Pair),
            Type::Float => Ok(if self.caps.float { Shape::F } else { Shape::I }),
            Type::Double => Ok(if self.caps.double { Shape::D } else { Shape::Pair }),
            Type::Int(bits) => self.err(format!("a value of type i{bits}")),
            _ => self.err("a value of an aggregate type"),
        }
    }

    fn new_val(&mut self, shape: Shape) -> Val {
        match shape {
            Shape::I => Val::I(self.fresh()),
            Shape::Pair => Val::Pair(self.fresh(), self.fresh()),
            Shape::F => Val::F(self.func.fresh(Class::F)),
            Shape::D => Val::D(self.func.fresh(Class::D)),
        }
    }

    fn constant(&mut self, value: u32) -> V {
        let v = self.fresh();
        self.push(Inst::Const(v, value));
        if value == 0 {
            self.zeros.insert(v);
        }
        if value <= 1 {
            self.flags.insert(v);
        }
        v
    }

    fn bin(&mut self, op: Op, a: V, b: Rhs) -> V {
        let v = self.fresh();
        self.push(Inst::Bin(op, v, a, b));
        v
    }

    fn cmp(&mut self, cond: Cond, a: V, b: Rhs) -> V {
        let v = self.fresh();
        self.push(Inst::Cmp(cond, v, a, b));
        self.flags.insert(v);
        v
    }

    fn zext(&mut self, v: V, bits: u32) -> V {
        if bits >= 32 || self.flags.contains(&v) {
            return v;
        }
        match bits {
            8 | 16 => {
                let dst = self.fresh();
                self.push(Inst::Ext { dst, src: v, bits: bits as u8, signed: false });
                dst
            }
            _ => {
                let dst = self.bin(Op::And, v, Rhs::Imm((1 << bits) - 1));
                if bits == 1 {
                    self.flags.insert(dst);
                }
                dst
            }
        }
    }

    fn sext(&mut self, v: V, bits: u32) -> V {
        match bits {
            32.. => v,
            8 | 16 => {
                let dst = self.fresh();
                self.push(Inst::Ext { dst, src: v, bits: bits as u8, signed: true });
                dst
            }
            _ => {
                let left = self.bin(Op::Shl, v, Rhs::Imm(32 - bits));
                self.bin(Op::Ashr, left, Rhs::Imm(32 - bits))
            }
        }
    }

    fn extend(&mut self, v: V, bits: u32, ext: Ext) -> V {
        match ext {
            Ext::Any => v,
            Ext::Zero => self.zext(v, bits),
            Ext::Sign => self.sext(v, bits),
        }
    }

    /// A constant pointer as a register.
    fn address_of(&mut self, value: &Const) -> Res<V> {
        let (symbol, offset) = self.sized(self.module.address(value))?;
        Ok(match symbol {
            Some(symbol) => {
                let v = self.fresh();
                self.push(Inst::Addr(v, mangle(&symbol), offset as i32));
                v
            }
            None => self.constant(offset as u32),
        })
    }

    /// An operand as registers; a constant is made where the operand is read.
    fn val(&mut self, ty: &Type, value: &Value) -> Res<Val> {
        let shape = self.shape(ty)?;
        let value = match value {
            Value::Local(id) => {
                return match self.vals[*id as usize] {
                    Some(val) => Ok(val),
                    None => self.err(format!("the local %{}, which no instruction defines", self.function.locals[*id as usize])),
                };
            }
            Value::Const(value) => value,
        };
        let bits = match value {
            Const::Int(value) => *value,
            Const::Float(value) if *ty == Type::Float => u64::from((*value as f32).to_bits()),
            Const::Float(value) => value.to_bits(),
            Const::Null | Const::Zero | Const::Undef => 0,
            Const::Arith { sub, a, b } if shape == Shape::I => {
                let a = self.int(&Type::Int(32), &Value::Const((**a).clone()), Ext::Any)?;
                let b = self.int(&Type::Int(32), &Value::Const((**b).clone()), Ext::Any)?;
                let d = self.fresh();
                self.push(Inst::Bin(if *sub { Op::Sub } else { Op::Add }, d, a, Rhs::V(b)));
                return Ok(Val::I(d));
            }
            _ if shape == Shape::I => return Ok(Val::I(self.address_of(value)?)),
            _ => return self.err("a constant of this form where a number is expected"),
        };
        Ok(match shape {
            Shape::I => Val::I(self.constant(bits as u32)),
            Shape::Pair => Val::Pair(self.constant(bits as u32), self.constant((bits >> 32) as u32)),
            Shape::F => {
                let v = self.func.fresh(Class::F);
                self.push(Inst::FConst(v, bits as u32));
                Val::F(v)
            }
            Shape::D => {
                let v = self.func.fresh(Class::D);
                self.push(Inst::DConst(v, bits));
                Val::D(v)
            }
        })
    }

    /// The number a constant integer of `bits` bits is once widened as `ext` says.
    fn widened(value: u64, bits: u32, ext: Ext) -> u32 {
        if bits >= 32 {
            return value as u32;
        }
        let masked = value as u32 & ((1 << bits) - 1);
        if ext == Ext::Sign && masked >> (bits - 1) != 0 { masked | !((1 << bits) - 1) } else { masked }
    }

    /// An integer or pointer operand as one register, widened as `ext` says.
    fn int(&mut self, ty: &Type, value: &Value, ext: Ext) -> Res<V> {
        if let Value::Const(Const::Int(value)) = value {
            return Ok(self.constant(Self::widened(*value, width(ty), ext)));
        }
        match self.val(ty, value)? {
            Val::I(v) => Ok(self.extend(v, width(ty), ext)),
            _ => self.err("a value that is not of 32 bits or fewer"),
        }
    }

    fn rhs(&mut self, ty: &Type, value: &Value, ext: Ext) -> Res<Rhs> {
        if let Value::Const(Const::Int(value)) = value {
            return Ok(Rhs::Imm(Self::widened(*value, width(ty), ext)));
        }
        if matches!(value, Value::Const(Const::Null | Const::Zero | Const::Undef)) {
            return Ok(Rhs::Imm(0));
        }
        Ok(Rhs::V(self.int(ty, value, ext)?))
    }

    fn pair(&mut self, ty: &Type, value: &Value) -> Res<(V, V)> {
        match self.val(ty, value)? {
            Val::Pair(lo, hi) => Ok((lo, hi)),
            _ => self.err("a value that is not of 64 bits"),
        }
    }

    /// An `i1` as a register that holds zero or one.
    fn cond(&mut self, value: &Value) -> Res<V> {
        self.int(&Type::Int(1), value, Ext::Zero)
    }

    fn abi(val: Val) -> AbiVal {
        match val {
            Val::I(v) => AbiVal::I32(v),
            Val::Pair(lo, hi) => AbiVal::I64 { lo, hi },
            Val::F(v) => AbiVal::F32(v),
            Val::D(v) => AbiVal::F64(v),
        }
    }

    /// A call of a helper of the runtime, or of the C library.
    fn helper(&mut self, name: &str, args: &[Val], ret: Shape) -> Val {
        let result = self.new_val(ret);
        self.push(Inst::Call {
            callee: Callee::Symbol(name.to_owned()),
            args: args.iter().map(|&arg| Self::abi(arg)).collect(),
            ret: Some(Self::abi(result)),
        });
        result
    }

    fn copy(&mut self, dst: Val, src: Val) {
        match (dst, src) {
            (Val::I(d), Val::I(s)) | (Val::F(d), Val::F(s)) | (Val::D(d), Val::D(s)) => self.push(Inst::Copy(d, s)),
            (Val::Pair(dl, dh), Val::Pair(sl, sh)) => {
                self.push(Inst::Copy(dl, sl));
                self.push(Inst::Copy(dh, sh));
            }
            _ => unreachable!("a move between values of two shapes"),
        }
    }

    fn mul_const(&mut self, v: V, by: u64) -> V {
        match by {
            1 => v,
            _ if by.is_power_of_two() => self.bin(Op::Shl, v, Rhs::Imm(by.trailing_zeros())),
            _ => self.bin(Op::Mul, v, Rhs::Imm(by as u32)),
        }
    }

    /// A pointer as a register and a number of bytes past it: the constant steps of the
    /// `getelementptr`s that lead to it are folded into the number.
    fn address(&mut self, ptr: &Value) -> Res<(V, i32)> {
        match ptr {
            Value::Local(id) => {
                let function = self.function;
                if let Some((block, at)) = self.defs[*id as usize]
                    && let InstKind::Gep { base_ty, ptr, indices } = &function.blocks[block].insts[at].kind
                    && indices.iter().all(|(_, index)| matches!(index, Value::Const(Const::Int(_))))
                {
                    let (base, offset) = self.address(ptr)?;
                    let (step, _) = self.gep_offsets(base_ty, indices)?;
                    if let Ok(total) = i32::try_from(i64::from(offset) + step) {
                        return Ok((base, total));
                    }
                }
                Ok((self.int(&Type::Ptr, ptr, Ext::Any)?, 0))
            }
            Value::Const(value) => {
                let (symbol, offset) = self.sized(self.module.address(value))?;
                match symbol {
                    Some(symbol) => {
                        let v = self.fresh();
                        self.push(Inst::Addr(v, mangle(&symbol), 0));
                        Ok((v, offset as i32))
                    }
                    None => Ok((self.constant(offset as u32), 0)),
                }
            }
        }
    }

    /// The constant bytes a `getelementptr` steps, and its steps by a register: each with the
    /// size it is multiplied by.
    #[allow(clippy::type_complexity)]
    fn gep_offsets<'b>(&self, base_ty: &Type, indices: &'b [(Type, Value)]) -> Res<(i64, Vec<(&'b Type, &'b Value, u64)>)> {
        let mut ty = base_ty.clone();
        let (mut offset, mut scaled) = (0i64, Vec::new());
        for (n, (index_ty, index)) in indices.iter().enumerate() {
            let constant = match index {
                Value::Const(Const::Int(value)) => Some(ir::sign_extend(*value, index_ty)),
                Value::Const(Const::Zero | Const::Undef | Const::Null) => Some(0),
                _ => None,
            };
            if n == 0 {
                let size = self.sized(self.module.size_of(&ty))?;
                match constant {
                    Some(index) => offset += index * size as i64,
                    None => scaled.push((index_ty, index, size)),
                }
                continue;
            }
            if let Some(index) = constant {
                let (next, step) = self.sized(self.module.step(&ty, index))?;
                offset += step;
                ty = next;
            } else {
                let Type::Array(_, element) = self.sized(self.module.resolve(&ty))?.clone() else {
                    return self.err("a getelementptr index by a register into a struct");
                };
                scaled.push((index_ty, index, self.sized(self.module.size_of(&element))?));
                ty = *element;
            }
        }
        Ok((offset, scaled))
    }

    fn mem_of(&self, ty: &Type) -> Res<(Shape, u64)> {
        let shape = self.shape(ty)?;
        if let Type::Int(bits) = ty
            && !matches!(bits, 1 | 8 | 16 | 32 | 64)
        {
            return self.err(format!("an i{bits} in memory"));
        }
        Ok((shape, self.sized(self.module.size_of(ty))?))
    }

    /// Whether an access of `size` bytes at the alignment the instruction states may be off
    /// the processor's alignment, and so is made a byte at a time.
    fn unaligned(&self, ty: &Type, size: u64, align: Option<u64>) -> Res<bool> {
        let natural = self.sized(self.module.align_of(ty))?.min(4);
        Ok(size > 1 && align.is_some_and(|align| align < natural))
    }

    /// The bytes of a word at an address, first to last, as the word's halves and bytes.
    fn word_bytes(&mut self, addr: V, off: i32) -> V {
        let mut word = None;
        for n in 0..4 {
            let byte = self.fresh();
            self.push(Inst::Load { dst: byte, addr, off: off + n, mem: Mem::I8 });
            let byte = self.zext(byte, 8);
            let shift = if self.caps.big_endian { 24 - 8 * n } else { 8 * n } as u32;
            let placed = if shift == 0 { byte } else { self.bin(Op::Shl, byte, Rhs::Imm(shift)) };
            word = Some(match word {
                Some(word) => self.bin(Op::Or, word, Rhs::V(placed)),
                None => placed,
            });
        }
        word.expect("four bytes were read")
    }

    fn store_bytes(&mut self, src: V, addr: V, off: i32, size: i32) {
        for n in 0..size {
            let shift = if self.caps.big_endian { 8 * (size - 1 - n) } else { 8 * n } as u32;
            let byte = if shift == 0 { src } else { self.bin(Op::Lshr, src, Rhs::Imm(shift)) };
            self.push(Inst::Store { src: byte, addr, off: off + n, mem: Mem::I8 });
        }
    }

    /// The offsets of the low and the high word of a 64-bit value in memory.
    fn halves(&self) -> (i32, i32) {
        if self.caps.big_endian { (4, 0) } else { (0, 4) }
    }

    fn load(&mut self, ty: &Type, ptr: &Value, align: Option<u64>) -> Res<Val> {
        let (shape, size) = self.mem_of(ty)?;
        let (addr, off) = self.address(ptr)?;
        let (lo_at, hi_at) = self.halves();
        if self.unaligned(ty, size, align)? {
            return Ok(match (shape, size) {
                (Shape::I, 2) => {
                    let (first, second) = (self.fresh(), self.fresh());
                    self.push(Inst::Load { dst: first, addr, off, mem: Mem::I8 });
                    self.push(Inst::Load { dst: second, addr, off: off + 1, mem: Mem::I8 });
                    let (high, low) = if self.caps.big_endian { (first, second) } else { (second, first) };
                    let (high, low) = (self.bin(Op::Shl, high, Rhs::Imm(8)), self.zext(low, 8));
                    Val::I(self.bin(Op::Or, high, Rhs::V(low)))
                }
                (Shape::I, _) => Val::I(self.word_bytes(addr, off)),
                (Shape::F, _) => {
                    let bits = self.word_bytes(addr, off);
                    let v = self.func.fresh(Class::F);
                    self.push(Inst::Conv(Conv::FromBits, v, bits));
                    Val::F(v)
                }
                (Shape::Pair | Shape::D, _) => {
                    let (lo, hi) = (self.word_bytes(addr, off + lo_at), self.word_bytes(addr, off + hi_at));
                    if shape == Shape::D {
                        let dst = self.func.fresh(Class::D);
                        self.push(Inst::BitsD { dst, lo, hi });
                        Val::D(dst)
                    } else {
                        Val::Pair(lo, hi)
                    }
                }
            });
        }
        let result = self.new_val(shape);
        match result {
            Val::I(dst) => {
                let mem = match size {
                    1 => Mem::I8,
                    2 => Mem::I16,
                    _ => Mem::I32,
                };
                self.push(Inst::Load { dst, addr, off, mem });
            }
            Val::Pair(lo, hi) => {
                self.push(Inst::Load { dst: lo, addr, off: off + lo_at, mem: Mem::I32 });
                self.push(Inst::Load { dst: hi, addr, off: off + hi_at, mem: Mem::I32 });
            }
            Val::F(dst) => self.push(Inst::Load { dst, addr, off, mem: Mem::F32 }),
            Val::D(dst) => self.push(Inst::Load { dst, addr, off, mem: Mem::F64 }),
        }
        Ok(result)
    }

    fn store(&mut self, ty: &Type, value: &Value, ptr: &Value, align: Option<u64>) -> Res<()> {
        let (_, size) = self.mem_of(ty)?;
        let mut val = self.val(ty, value)?;
        if *ty == Type::Int(1)
            && let Val::I(v) = val
        {
            val = Val::I(self.zext(v, 1));
        }
        let (addr, off) = self.address(ptr)?;
        let (lo_at, hi_at) = self.halves();
        if self.unaligned(ty, size, align)? {
            match val {
                Val::I(src) => self.store_bytes(src, addr, off, size as i32),
                Val::F(src) => {
                    let bits = self.fresh();
                    self.push(Inst::Conv(Conv::Bits, bits, src));
                    self.store_bytes(bits, addr, off, 4);
                }
                Val::Pair(..) | Val::D(_) => {
                    let (lo, hi) = match val {
                        Val::D(src) => {
                            let (lo, hi) = (self.fresh(), self.fresh());
                            self.push(Inst::DBits { lo, hi, src });
                            (lo, hi)
                        }
                        Val::Pair(lo, hi) => (lo, hi),
                        _ => unreachable!(),
                    };
                    self.store_bytes(lo, addr, off + lo_at, 4);
                    self.store_bytes(hi, addr, off + hi_at, 4);
                }
            }
            return Ok(());
        }
        match val {
            Val::I(src) => {
                let mem = match size {
                    1 => Mem::I8,
                    2 => Mem::I16,
                    _ => Mem::I32,
                };
                self.push(Inst::Store { src, addr, off, mem });
            }
            Val::Pair(lo, hi) => {
                self.push(Inst::Store { src: lo, addr, off: off + lo_at, mem: Mem::I32 });
                self.push(Inst::Store { src: hi, addr, off: off + hi_at, mem: Mem::I32 });
            }
            Val::F(src) => self.push(Inst::Store { src, addr, off, mem: Mem::F32 }),
            Val::D(src) => self.push(Inst::Store { src, addr, off, mem: Mem::F64 }),
        }
        Ok(())
    }

    fn cmp64(&mut self, pred: IPred, a: (V, V), b: (V, V)) -> V {
        let ((alo, ahi), (blo, bhi)) = (a, b);
        let (high, low) = match pred {
            IPred::Eq | IPred::Ne => {
                let (x, y) = (self.bin(Op::Xor, alo, Rhs::V(blo)), self.bin(Op::Xor, ahi, Rhs::V(bhi)));
                let both = self.bin(Op::Or, x, Rhs::V(y));
                return self.cmp(if pred == IPred::Eq { Cond::Eq } else { Cond::Ne }, both, Rhs::Imm(0));
            }
            IPred::Ugt => (Cond::Ugt, Cond::Ugt),
            IPred::Uge => (Cond::Ugt, Cond::Uge),
            IPred::Ult => (Cond::Ult, Cond::Ult),
            IPred::Ule => (Cond::Ult, Cond::Ule),
            IPred::Sgt => (Cond::Sgt, Cond::Ugt),
            IPred::Sge => (Cond::Sgt, Cond::Uge),
            IPred::Slt => (Cond::Slt, Cond::Ult),
            IPred::Sle => (Cond::Slt, Cond::Ule),
        };
        let above = self.cmp(high, ahi, Rhs::V(bhi));
        let same = self.cmp(Cond::Eq, ahi, Rhs::V(bhi));
        let below = self.cmp(low, alo, Rhs::V(blo));
        let tie = self.bin(Op::And, same, Rhs::V(below));
        let result = self.bin(Op::Or, above, Rhs::V(tie));
        self.flags.insert(result);
        result
    }

    /// The condition of a 32-bit comparison and its operands, widened as the predicate reads
    /// them.
    fn cmp32(&mut self, pred: IPred, ty: &Type, a: &Value, b: &Value) -> Res<(Cond, V, Rhs)> {
        let (cond, ext) = match pred {
            IPred::Eq => (Cond::Eq, Ext::Zero),
            IPred::Ne => (Cond::Ne, Ext::Zero),
            IPred::Ugt => (Cond::Ugt, Ext::Zero),
            IPred::Uge => (Cond::Uge, Ext::Zero),
            IPred::Ult => (Cond::Ult, Ext::Zero),
            IPred::Ule => (Cond::Ule, Ext::Zero),
            IPred::Sgt => (Cond::Sgt, Ext::Sign),
            IPred::Sge => (Cond::Sge, Ext::Sign),
            IPred::Slt => (Cond::Slt, Ext::Sign),
            IPred::Sle => (Cond::Sle, Ext::Sign),
        };
        Ok((cond, self.int(ty, a, ext)?, self.rhs(ty, b, ext)?))
    }

    fn icmp(&mut self, pred: IPred, ty: &Type, a: &Value, b: &Value) -> Res<V> {
        if self.shape(ty)? == Shape::Pair {
            let (a, b) = (self.pair(ty, a)?, self.pair(ty, b)?);
            return Ok(self.cmp64(pred, a, b));
        }
        let (cond, a, b) = self.cmp32(pred, ty, a, b)?;
        Ok(self.cmp(cond, a, b))
    }

    fn select(&mut self, cond: V, a: Val, b: Val) -> Val {
        let one = |this: &mut Self, class: Class, a: V, b: V| {
            let dst = this.func.fresh(class);
            this.push(Inst::Select { dst, cond, a, b });
            dst
        };
        match (a, b) {
            (Val::I(a), Val::I(b)) => Val::I(one(self, Class::I, a, b)),
            (Val::F(a), Val::F(b)) => Val::F(one(self, Class::F, a, b)),
            (Val::D(a), Val::D(b)) => Val::D(one(self, Class::D, a, b)),
            (Val::Pair(al, ah), Val::Pair(bl, bh)) => Val::Pair(one(self, Class::I, al, bl), one(self, Class::I, ah, bh)),
            _ => unreachable!("a select between values of two shapes"),
        }
    }

    fn shift64(&mut self, op: BinOp, a: (V, V), count: u32) -> (V, V) {
        let (lo, hi) = a;
        let count = count & 63;
        let (near, far, fill) = match op {
            BinOp::Shl => (Op::Shl, Op::Lshr, None),
            BinOp::LShr => (Op::Lshr, Op::Shl, None),
            _ => (Op::Ashr, Op::Shl, Some(self.bin(Op::Ashr, hi, Rhs::Imm(31)))),
        };
        // `from` is the half the bits leave and `into` the one they arrive in.
        let (from, into) = if op == BinOp::Shl { (lo, hi) } else { (hi, lo) };
        let (moved_from, moved_into) = match count {
            0 => (from, into),
            1..32 => {
                let kept = self.bin(if op == BinOp::Shl { Op::Shl } else { Op::Lshr }, into, Rhs::Imm(count));
                let carried = self.bin(far, from, Rhs::Imm(32 - count));
                (self.bin(near, from, Rhs::Imm(count)), self.bin(Op::Or, kept, Rhs::V(carried)))
            }
            _ => {
                let arrived = if count == 32 { from } else { self.bin(near, from, Rhs::Imm(count - 32)) };
                (fill.unwrap_or_else(|| self.constant(0)), arrived)
            }
        };
        if op == BinOp::Shl { (moved_from, moved_into) } else { (moved_into, moved_from) }
    }

    fn bin64(&mut self, op: BinOp, ty: &Type, a: &Value, b: &Value) -> Res<Val> {
        let (alo, ahi) = self.pair(ty, a)?;
        if matches!(op, BinOp::Shl | BinOp::LShr | BinOp::AShr)
            && let Value::Const(Const::Int(count)) = b
        {
            let (lo, hi) = self.shift64(op, (alo, ahi), *count as u32);
            return Ok(Val::Pair(lo, hi));
        }
        let (blo, bhi) = self.pair(ty, b)?;
        let (a, b) = (Val::Pair(alo, ahi), Val::Pair(blo, bhi));
        Ok(match op {
            BinOp::Add | BinOp::Sub => {
                let (lo, hi) = (self.fresh(), self.fresh());
                self.push(Inst::AddWide { sub: op == BinOp::Sub, lo, hi, alo, ahi, blo, bhi });
                Val::Pair(lo, hi)
            }
            BinOp::And | BinOp::Or | BinOp::Xor => {
                let op = match op {
                    BinOp::And => Op::And,
                    BinOp::Or => Op::Or,
                    _ => Op::Xor,
                };
                Val::Pair(self.bin(op, alo, Rhs::V(blo)), self.bin(op, ahi, Rhs::V(bhi)))
            }
            BinOp::Mul => {
                let (lo, hi) = (self.fresh(), self.fresh());
                if self.extended.get(&ahi) == Some(&alo) && self.extended.get(&bhi) == Some(&blo) {
                    self.push(Inst::MulWide { signed: true, lo, hi, a: alo, b: blo });
                    return Ok(Val::Pair(lo, hi));
                }
                self.push(Inst::MulWide { signed: false, lo, hi, a: alo, b: blo });
                let mut high = hi;
                for (x, y) in [(alo, bhi), (ahi, blo)] {
                    if !self.zeros.contains(&x) && !self.zeros.contains(&y) {
                        let cross = self.bin(Op::Mul, x, Rhs::V(y));
                        high = self.bin(Op::Add, high, Rhs::V(cross));
                    }
                }
                Val::Pair(lo, high)
            }
            BinOp::Shl | BinOp::LShr | BinOp::AShr => {
                let name = match op {
                    BinOp::Shl => "__ra_shl64",
                    BinOp::LShr => "__ra_lshr64",
                    _ => "__ra_ashr64",
                };
                self.helper(name, &[a, Val::I(blo)], Shape::Pair)
            }
            BinOp::UDiv => self.helper("__ra_udiv64", &[a, b], Shape::Pair),
            BinOp::SDiv => self.helper("__ra_sdiv64", &[a, b], Shape::Pair),
            BinOp::URem => self.helper("__ra_urem64", &[a, b], Shape::Pair),
            BinOp::SRem => self.helper("__ra_srem64", &[a, b], Shape::Pair),
            _ => return self.err("a floating-point operation on integers"),
        })
    }

    fn bin32(&mut self, op: BinOp, ty: &Type, a: &Value, b: &Value) -> Res<Val> {
        let plain = |op| Some((op, Ext::Any, Ext::Any));
        let direct = match op {
            BinOp::Add => plain(Op::Add),
            BinOp::Sub => plain(Op::Sub),
            BinOp::Mul => plain(Op::Mul),
            BinOp::And => plain(Op::And),
            BinOp::Or => plain(Op::Or),
            BinOp::Xor => plain(Op::Xor),
            BinOp::Shl => Some((Op::Shl, Ext::Any, Ext::Zero)),
            BinOp::LShr => Some((Op::Lshr, Ext::Zero, Ext::Zero)),
            BinOp::AShr => Some((Op::Ashr, Ext::Sign, Ext::Zero)),
            _ => None,
        };
        if let Some((op, ext_a, ext_b)) = direct {
            let a = self.int(ty, a, ext_a)?;
            let b = self.rhs(ty, b, ext_b)?;
            let shift = matches!(op, Op::Shl | Op::Lshr | Op::Ashr);
            return Ok(match b {
                Rhs::V(count) if shift && !self.caps.variable_shift => {
                    let name = match op {
                        Op::Shl => "__ra_shl32",
                        Op::Lshr => "__ra_lshr32",
                        _ => "__ra_ashr32",
                    };
                    self.helper(name, &[Val::I(a), Val::I(count)], Shape::I)
                }
                Rhs::Imm(count) if shift => Val::I(self.bin(op, a, Rhs::Imm(count & 31))),
                _ => Val::I(self.bin(op, a, b)),
            });
        }
        let (name, ext) = match op {
            BinOp::UDiv => ("__ra_udiv32", Ext::Zero),
            BinOp::URem => ("__ra_urem32", Ext::Zero),
            BinOp::SDiv => ("__ra_sdiv32", Ext::Sign),
            BinOp::SRem => ("__ra_srem32", Ext::Sign),
            _ => return self.err("a floating-point operation on integers"),
        };
        if self.caps.divide {
            return self.err("a processor that divides has no selection for it yet");
        }
        let (a, b) = (self.int(ty, a, ext)?, self.int(ty, b, ext)?);
        Ok(self.helper(name, &[Val::I(a), Val::I(b)], Shape::I))
    }

    /// `f32` or `f64`, for a helper's name.
    fn fname(ty: &Type) -> &'static str {
        if *ty == Type::Float { "f32" } else { "f64" }
    }

    fn fbin(&mut self, op: BinOp, ty: &Type, a: Val, b: Val) -> Val {
        let (fop, word) = match op {
            BinOp::FAdd => (FOp::Add, "add"),
            BinOp::FSub => (FOp::Sub, "sub"),
            BinOp::FMul => (FOp::Mul, "mul"),
            BinOp::FDiv => (FOp::Div, "div"),
            _ => {
                let shape = if matches!(a, Val::I(_) | Val::F(_)) { a } else { b };
                let ret = match shape {
                    Val::I(_) => Shape::I,
                    Val::F(_) => Shape::F,
                    Val::D(_) => Shape::D,
                    Val::Pair(..) => Shape::Pair,
                };
                return self.helper(if *ty == Type::Float { "fmodf" } else { "fmod" }, &[a, b], ret);
            }
        };
        match (a, b) {
            (Val::F(a), Val::F(b)) => {
                let dst = self.func.fresh(Class::F);
                self.push(Inst::FBin(fop, dst, a, b));
                Val::F(dst)
            }
            (Val::D(a), Val::D(b)) => {
                let dst = self.func.fresh(Class::D);
                self.push(Inst::FBin(fop, dst, a, b));
                Val::D(dst)
            }
            _ => {
                let ret = if matches!(a, Val::I(_)) { Shape::I } else { Shape::Pair };
                self.helper(&format!("__ra_{}_{word}", Self::fname(ty)), &[a, b], ret)
            }
        }
    }

    /// One where `a == b`, or `a > b`, and neither is a NaN.
    fn fcmp_one(&mut self, gt: bool, ty: &Type, a: Val, b: Val) -> V {
        let result = match (a, b) {
            (Val::F(a), Val::F(b)) | (Val::D(a), Val::D(b)) => {
                let dst = self.fresh();
                self.push(Inst::FCmp { gt, dst, a, b });
                dst
            }
            _ => {
                let name = format!("__ra_{}_{}", Self::fname(ty), if gt { "gt" } else { "eq" });
                let Val::I(v) = self.helper(&name, &[a, b], Shape::I) else { unreachable!() };
                v
            }
        };
        self.flags.insert(result);
        result
    }

    #[allow(clippy::many_single_char_names)]
    fn fcmp(&mut self, pred: FPred, ty: &Type, a: Val, b: Val) -> V {
        use FPred::{False, Oeq, Oge, Ogt, Ole, Olt, One, Ord, True, Ueq, Uge, Ugt, Ule, Ult, Une, Uno};
        // Each unordered predicate is the ordered one it is the opposite of, turned round.
        let (ordered, negate) = match pred {
            Ueq => (One, true),
            Ugt => (Ole, true),
            Uge => (Olt, true),
            Ult => (Oge, true),
            Ule => (Ogt, true),
            Une => (Oeq, true),
            Uno => (Ord, true),
            True => (False, true),
            other => (other, false),
        };
        let either = |this: &mut Self, x: V, y: V| {
            let v = this.bin(Op::Or, x, Rhs::V(y));
            this.flags.insert(v);
            v
        };
        let result = match ordered {
            False => self.constant(0),
            Oeq => self.fcmp_one(false, ty, a, b),
            Ogt => self.fcmp_one(true, ty, a, b),
            Olt => self.fcmp_one(true, ty, b, a),
            Oge => {
                let (x, y) = (self.fcmp_one(true, ty, a, b), self.fcmp_one(false, ty, a, b));
                either(self, x, y)
            }
            Ole => {
                let (x, y) = (self.fcmp_one(true, ty, b, a), self.fcmp_one(false, ty, a, b));
                either(self, x, y)
            }
            One => {
                let (x, y) = (self.fcmp_one(true, ty, a, b), self.fcmp_one(true, ty, b, a));
                either(self, x, y)
            }
            _ => {
                let (x, y) = (self.fcmp_one(false, ty, a, a), self.fcmp_one(false, ty, b, b));
                let v = self.bin(Op::And, x, Rhs::V(y));
                self.flags.insert(v);
                v
            }
        };
        if negate {
            let v = self.bin(Op::Xor, result, Rhs::Imm(1));
            self.flags.insert(v);
            v
        } else {
            result
        }
    }

    fn fconst(&mut self, ty: &Type, value: f64) -> Res<Val> {
        self.val(ty, &Value::Const(Const::Float(value)))
    }

    fn conv(&mut self, conv: Conv, class: Class, src: V) -> V {
        let dst = self.func.fresh(class);
        self.push(Inst::Conv(conv, dst, src));
        dst
    }

    fn cast(&mut self, op: CastOp, from: &Type, value: &Value, to: &Type) -> Res<Val> {
        let (from_bits, to_bits) = (width(from), width(to));
        let to_shape = self.shape(to)?;
        let native = |val: Val| matches!(val, Val::F(_) | Val::D(_));
        Ok(match op {
            CastOp::Freeze => self.val(from, value)?,
            CastOp::Trunc | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::ZExt => match (self.val(from, value)?, to_shape) {
                (Val::Pair(lo, _), Shape::I) => Val::I(lo),
                (Val::I(v), Shape::I) if to_bits > from_bits => Val::I(self.zext(v, from_bits)),
                (Val::I(v), Shape::Pair) => Val::Pair(self.zext(v, from_bits), self.constant(0)),
                (val, _) => val,
            },
            CastOp::SExt => {
                let v = self.int(from, value, Ext::Sign)?;
                if to_shape == Shape::Pair {
                    let high = self.bin(Op::Ashr, v, Rhs::Imm(31));
                    self.extended.insert(high, v);
                    Val::Pair(v, high)
                } else {
                    Val::I(v)
                }
            }
            CastOp::Bitcast => match (self.val(from, value)?, to_shape) {
                (Val::F(v), Shape::I) => Val::I(self.conv(Conv::Bits, Class::I, v)),
                (Val::I(v), Shape::F) => Val::F(self.conv(Conv::FromBits, Class::F, v)),
                (Val::D(src), Shape::Pair) => {
                    let (lo, hi) = (self.fresh(), self.fresh());
                    self.push(Inst::DBits { lo, hi, src });
                    Val::Pair(lo, hi)
                }
                (Val::Pair(lo, hi), Shape::D) => {
                    let dst = self.func.fresh(Class::D);
                    self.push(Inst::BitsD { dst, lo, hi });
                    Val::D(dst)
                }
                (val, _) => val,
            },
            CastOp::SIToFP | CastOp::UIToFP => {
                let signed = op == CastOp::SIToFP;
                let name = |from: &str| format!("__ra_{from}_to_{}", Self::fname(to));
                if from_bits == 64 {
                    let (lo, hi) = self.pair(from, value)?;
                    return Ok(self.helper(&name(if signed { "i64" } else { "u64" }), &[Val::Pair(lo, hi)], to_shape));
                }
                let v = self.int(from, value, if signed { Ext::Sign } else { Ext::Zero })?;
                // An unsigned integer of fewer than 32 bits is not negative as a signed one.
                let signed = signed || from_bits < 32;
                match (to_shape, signed) {
                    (Shape::F, true) => Val::F(self.conv(Conv::FromInt, Class::F, v)),
                    (Shape::D, true) => Val::D(self.conv(Conv::FromInt, Class::D, v)),
                    (Shape::F | Shape::D, false) if self.caps.double => {
                        // As a signed integer, and two to the 32 more where that is negative.
                        let wide = self.conv(Conv::FromInt, Class::D, v);
                        let negative = self.cmp(Cond::Slt, v, Rhs::Imm(0));
                        let (more, none) = (self.fconst(&Type::Double, 4_294_967_296.0)?, self.fconst(&Type::Double, 0.0)?);
                        let Val::D(add) = self.select(negative, more, none) else { unreachable!() };
                        let Val::D(sum) = self.fbin(BinOp::FAdd, &Type::Double, Val::D(wide), Val::D(add)) else { unreachable!() };
                        if to_shape == Shape::F { Val::F(self.conv(Conv::Narrow, Class::F, sum)) } else { Val::D(sum) }
                    }
                    _ => self.helper(&name(if signed { "i32" } else { "u32" }), &[Val::I(v)], to_shape),
                }
            }
            CastOp::FPToSI | CastOp::FPToUI => {
                let src = self.val(from, value)?;
                // A result of fewer than 32 bits that is in range is the same signed or not.
                let signed = op == CastOp::FPToSI || to_bits < 32;
                let name = |to: &str| format!("__ra_{}_to_{to}", Self::fname(from));
                if to_shape == Shape::Pair {
                    return Ok(self.helper(&name(if signed { "i64" } else { "u64" }), &[src], Shape::Pair));
                }
                match (src, signed) {
                    (Val::F(v) | Val::D(v), true) => Val::I(self.conv(Conv::ToInt, Class::I, v)),
                    (Val::F(v) | Val::D(v), false) => {
                        // Below two to the 31 as a signed integer; from there up, that much is
                        // taken off first and put back as the top bit.
                        let limit = self.fconst(from, 2_147_483_648.0)?;
                        let low = self.conv(Conv::ToInt, Class::I, v);
                        let (Val::F(less) | Val::D(less)) = self.fbin(BinOp::FSub, from, src, limit) else { unreachable!() };
                        let high = self.conv(Conv::ToInt, Class::I, less);
                        let high = self.bin(Op::Xor, high, Rhs::Imm(0x8000_0000));
                        let below = self.fcmp_one(true, from, limit, src);
                        self.select(below, Val::I(low), Val::I(high))
                    }
                    _ => self.helper(&name(if signed { "i32" } else { "u32" }), &[src], Shape::I),
                }
            }
            CastOp::FPExt | CastOp::FPTrunc => {
                let src = self.val(from, value)?;
                if from == to {
                    return Ok(src);
                }
                match (src, to_shape) {
                    (Val::F(v), Shape::D) => Val::D(self.conv(Conv::Widen, Class::D, v)),
                    (Val::D(v), Shape::F) => Val::F(self.conv(Conv::Narrow, Class::F, v)),
                    _ => {
                        debug_assert!(!native(src) || to_shape == Shape::Pair);
                        self.helper(&format!("__ra_{}_to_{}", Self::fname(from), Self::fname(to)), &[src], to_shape)
                    }
                }
            }
        })
    }

    /// An argument or a result as the calling convention passes it.
    fn passed(&mut self, ty: &Type, value: &Value, attrs: Attrs) -> Res<AbiVal> {
        if attrs.sret {
            return Ok(AbiVal::Sret(self.int(&Type::Ptr, value, Ext::Any)?));
        }
        let ext = if attrs.signext {
            Ext::Sign
        } else if attrs.zeroext {
            Ext::Zero
        } else {
            Ext::Any
        };
        Ok(match self.shape(ty)? {
            Shape::I if matches!(ty, Type::Int(_) | Type::Ptr) => AbiVal::I32(self.int(ty, value, ext)?),
            _ => Self::abi(self.val(ty, value)?),
        })
    }

    /// The intrinsics the back end has: `Ok(None)` for one that leaves no code.
    fn intrinsic(&mut self, name: &str, ret: &Type, args: &[(Type, Value, Attrs)]) -> Res<Option<Val>> {
        let starts = |prefix: &str| name.starts_with(prefix);
        if ["llvm.lifetime.", "llvm.dbg.", "llvm.assume", "llvm.experimental.noalias.scope.decl", "llvm.donothing"]
            .iter()
            .any(|p| starts(p))
        {
            return Ok(None);
        }
        let line = self.line;
        let arg = |n: usize| -> Res<&(Type, Value, Attrs)> { args.get(n).ok_or_else(|| Error::at(line, format!("the intrinsic @{name}"))) };
        for (prefix, function) in [("llvm.memcpy.", "memcpy"), ("llvm.memmove.", "memmove"), ("llvm.memset.", "memset")] {
            if starts(prefix) {
                let dst = self.int(&Type::Ptr, &arg(0)?.1, Ext::Any)?;
                let second = if function == "memset" {
                    self.int(&arg(1)?.0, &arg(1)?.1, Ext::Zero)?
                } else {
                    self.int(&Type::Ptr, &arg(1)?.1, Ext::Any)?
                };
                let (len_ty, len, _) = arg(2)?;
                let (Val::I(len) | Val::Pair(len, _)) = self.val(len_ty, len)? else {
                    return self.err("a length that is no integer");
                };
                self.helper(function, &[Val::I(dst), Val::I(second), Val::I(len)], Shape::I);
                return Ok(None);
            }
        }
        let (ty, a) = (&arg(0)?.0, &arg(0)?.1);
        if ["llvm.smax.", "llvm.smin.", "llvm.umax.", "llvm.umin."].iter().any(|p| starts(p)) {
            let pred = match &name[5..9] {
                "smax" => IPred::Sgt,
                "smin" => IPred::Slt,
                "umax" => IPred::Ugt,
                _ => IPred::Ult,
            };
            let b = &arg(1)?.1;
            let first = self.icmp(pred, ty, a, b)?;
            let (a, b) = (self.val(ty, a)?, self.val(ty, b)?);
            return Ok(Some(self.select(first, a, b)));
        }
        if starts("llvm.abs.") {
            let zero = Value::Const(Const::Int(0));
            let negative = self.icmp(IPred::Slt, ty, a, &zero)?;
            let negated = self.binary(BinOp::Sub, ty, &zero, a)?;
            let a = self.val(ty, a)?;
            return Ok(Some(self.select(negative, negated, a)));
        }
        if starts("llvm.fabs.") {
            return Ok(Some(match self.val(ty, a)? {
                Val::F(v) => {
                    let dst = self.func.fresh(Class::F);
                    self.push(Inst::FAbs(dst, v));
                    Val::F(dst)
                }
                Val::D(v) => {
                    let dst = self.func.fresh(Class::D);
                    self.push(Inst::FAbs(dst, v));
                    Val::D(dst)
                }
                Val::I(v) => Val::I(self.bin(Op::And, v, Rhs::Imm(0x7fff_ffff))),
                Val::Pair(lo, hi) => Val::Pair(lo, self.bin(Op::And, hi, Rhs::Imm(0x7fff_ffff))),
            }));
        }
        if starts("llvm.fmuladd.") {
            // The product and the sum, each rounded: one of the two results the intrinsic allows.
            let (x, y, z) = (self.val(ty, a)?, self.val(ty, &arg(1)?.1)?, self.val(ty, &arg(2)?.1)?);
            let product = self.fbin(BinOp::FMul, ty, x, y);
            return Ok(Some(self.fbin(BinOp::FAdd, ty, product, z)));
        }
        if starts("llvm.bswap.") {
            let swap = |this: &mut Self, v: V| {
                let (top, bottom) = (this.bin(Op::Lshr, v, Rhs::Imm(24)), this.bin(Op::Shl, v, Rhs::Imm(24)));
                let (up, down) = (this.bin(Op::Shl, v, Rhs::Imm(8)), this.bin(Op::Lshr, v, Rhs::Imm(8)));
                let (up, down) = (this.bin(Op::And, up, Rhs::Imm(0x00ff_0000)), this.bin(Op::And, down, Rhs::Imm(0xff00)));
                let (outer, inner) = (this.bin(Op::Or, top, Rhs::V(bottom)), this.bin(Op::Or, up, Rhs::V(down)));
                this.bin(Op::Or, outer, Rhs::V(inner))
            };
            return Ok(Some(match (self.val(ty, a)?, ret) {
                (Val::I(v), Type::Int(32)) => Val::I(swap(self, v)),
                (Val::I(v), Type::Int(16)) => {
                    let swapped = swap(self, v);
                    Val::I(self.bin(Op::Lshr, swapped, Rhs::Imm(16)))
                }
                (Val::Pair(lo, hi), _) => Val::Pair(swap(self, hi), swap(self, lo)),
                _ => return self.err(format!("the intrinsic @{name}")),
            }));
        }
        if starts("llvm.fshl.") || starts("llvm.fshr.") {
            // The funnel shifts by a constant: two shifts and an `or`.
            let left = starts("llvm.fshl.");
            let (high, low, count) = (a, &arg(1)?.1, &arg(2)?.1);
            let (Value::Const(Const::Int(count)), bits @ (32 | 64)) = (count, width(ty)) else {
                return self.err(format!("the intrinsic @{name} by a count that is no constant, or on a width that is not 32 or 64"));
            };
            let count = (*count % u64::from(bits)) as u32;
            if count == 0 {
                return Ok(Some(self.val(ty, if left { high } else { low })?));
            }
            let (up, down) = if left { (count, bits - count) } else { (bits - count, count) };
            return Ok(Some(if bits == 32 {
                let (high, low) = (self.int(ty, high, Ext::Any)?, self.int(ty, low, Ext::Any)?);
                let (high, low) = (self.bin(Op::Shl, high, Rhs::Imm(up)), self.bin(Op::Lshr, low, Rhs::Imm(down)));
                Val::I(self.bin(Op::Or, high, Rhs::V(low)))
            } else {
                let (high, low) = (self.pair(ty, high)?, self.pair(ty, low)?);
                let (high, low) = (self.shift64(BinOp::Shl, high, up), self.shift64(BinOp::LShr, low, down));
                Val::Pair(self.bin(Op::Or, high.0, Rhs::V(low.0)), self.bin(Op::Or, high.1, Rhs::V(low.1)))
            }));
        }
        self.err(format!("the intrinsic @{name}"))
    }

    fn binary(&mut self, op: BinOp, ty: &Type, a: &Value, b: &Value) -> Res<Val> {
        match ty {
            Type::Float | Type::Double => {
                let (a, b) = (self.val(ty, a)?, self.val(ty, b)?);
                Ok(self.fbin(op, ty, a, b))
            }
            Type::Int(64) => self.bin64(op, ty, a, b),
            _ => self.bin32(op, ty, a, b),
        }
    }

    /// A block made while lowering the block `group` of the IR, laid out after `after`.
    fn new_block(&mut self, group: Option<usize>, after: B) -> B {
        let block = self.func.blocks.len();
        self.func.blocks.push(Block { insts: Vec::new(), term: Term::Unreachable });
        let at = self.func.order.iter().position(|&b| b == after).expect("the block is laid out");
        self.func.order.insert(at + 1, block);
        if let Some(group) = group {
            self.groups[group].push(block);
        }
        block
    }

    fn terminator(&mut self, at: usize, kind: &InstKind) -> Res<Term> {
        Ok(match kind {
            InstKind::Br(target) => Term::Jump(*target as B),
            InstKind::CondBr { cond, then, otherwise } => {
                let (then, otherwise) = (*then as B, *otherwise as B);
                let function = self.function;
                if let Value::Local(id) = cond
                    && self.fused.contains(id)
                    && let Some((block, place)) = self.defs[*id as usize]
                    && let InstKind::ICmp { pred, ty, a, b } = &function.blocks[block].insts[place].kind
                {
                    let (cond, a, b) = self.cmp32(*pred, ty, a, b)?;
                    Term::Br(cond, a, b, then, otherwise)
                } else {
                    let cond = self.cond(cond)?;
                    Term::Br(Cond::Ne, cond, Rhs::Imm(0), then, otherwise)
                }
            }
            InstKind::Switch { ty, value, default, cases } => {
                // A chain of comparisons, each in a block of its own after the first.
                let wide = self.shape(ty)? == Shape::Pair;
                let value = self.val(ty, value)?;
                let narrow = match value {
                    Val::I(v) => self.zext(v, width(ty)),
                    _ => 0,
                };
                if cases.is_empty() {
                    return Ok(Term::Jump(*default as B));
                }
                for (n, (case, target)) in cases.iter().enumerate() {
                    let last = n + 1 == cases.len();
                    let (cond, a, b) = match value {
                        Val::Pair(lo, hi) if wide => {
                            let (x, y) =
                                (self.bin(Op::Xor, lo, Rhs::Imm(*case as u32)), self.bin(Op::Xor, hi, Rhs::Imm((*case >> 32) as u32)));
                            (Cond::Eq, self.bin(Op::Or, x, Rhs::V(y)), Rhs::Imm(0))
                        }
                        _ => (Cond::Eq, narrow, Rhs::Imm(*case as u32)),
                    };
                    if last {
                        return Ok(Term::Br(cond, a, b, *target as B, *default as B));
                    }
                    let next = self.new_block(Some(at), self.cur);
                    self.func.blocks[self.cur].term = Term::Br(cond, a, b, *target as B, next);
                    self.cur = next;
                }
                unreachable!("the last case returns")
            }
            InstKind::Ret(None) => Term::Ret(None),
            InstKind::Ret(Some((ty, value))) => Term::Ret(Some(self.passed(ty, value, self.function.ret_attrs)?)),
            InstKind::Unreachable => Term::Unreachable,
            _ => unreachable!("not a terminator"),
        })
    }

    fn block(&mut self, at: usize) -> Res<()> {
        let function = self.function;
        self.cur = at;
        for inst in &function.blocks[at].insts {
            self.line = inst.line;
            let result: Option<Val> = match &inst.kind {
                InstKind::Bin { op, ty, a, b } => Some(self.binary(*op, ty, a, b)?),
                InstKind::FNeg { ty, a } => Some(match self.val(ty, a)? {
                    Val::F(v) => {
                        let dst = self.func.fresh(Class::F);
                        self.push(Inst::FNeg(dst, v));
                        Val::F(dst)
                    }
                    Val::D(v) => {
                        let dst = self.func.fresh(Class::D);
                        self.push(Inst::FNeg(dst, v));
                        Val::D(dst)
                    }
                    Val::I(v) => Val::I(self.bin(Op::Xor, v, Rhs::Imm(0x8000_0000))),
                    Val::Pair(lo, hi) => Val::Pair(lo, self.bin(Op::Xor, hi, Rhs::Imm(0x8000_0000))),
                }),
                InstKind::ICmp { pred, ty, a, b } => {
                    if inst.dst.is_some_and(|dst| self.fused.contains(&dst)) {
                        continue;
                    }
                    Some(Val::I(self.icmp(*pred, ty, a, b)?))
                }
                InstKind::FCmp { pred, ty, a, b } => {
                    let (a, b) = (self.val(ty, a)?, self.val(ty, b)?);
                    Some(Val::I(self.fcmp(*pred, ty, a, b)))
                }
                InstKind::Select { cond, ty, a, b } => {
                    let cond = self.cond(cond)?;
                    let (a, b) = (self.val(ty, a)?, self.val(ty, b)?);
                    Some(self.select(cond, a, b))
                }
                // The moves a phi stands for are written once every block is.
                InstKind::Phi { .. } => continue,
                InstKind::Br(_) | InstKind::CondBr { .. } | InstKind::Switch { .. } | InstKind::Ret(_) | InstKind::Unreachable => {
                    let term = self.terminator(at, &inst.kind)?;
                    self.func.blocks[self.cur].term = term;
                    None
                }
                InstKind::Call { ret, ret_attrs: _, callee, args } => {
                    if let Value::Const(Const::Global(name)) = callee
                        && name.starts_with("llvm.")
                    {
                        self.intrinsic(name, ret, args)?
                    } else {
                        let target = match callee {
                            Value::Const(Const::Global(name)) => Callee::Symbol(mangle(name)),
                            other => Callee::Register(self.int(&Type::Ptr, other, Ext::Any)?),
                        };
                        let mut passed = Vec::new();
                        for (ty, value, attrs) in args {
                            passed.push(self.passed(ty, value, *attrs)?);
                        }
                        let result = if *ret == Type::Void { None } else { Some(self.new_val(self.shape(ret)?)) };
                        self.push(Inst::Call { callee: target, args: passed, ret: result.map(Self::abi) });
                        result
                    }
                }
                InstKind::Load { ty, ptr, align } => Some(self.load(ty, ptr, *align)?),
                InstKind::Store { ty, value, ptr, align } => {
                    self.store(ty, value, ptr, *align)?;
                    None
                }
                InstKind::Alloca { ty, count, align } => {
                    let count = match count {
                        None => 1,
                        Some((_, Value::Const(Const::Int(count)))) => *count,
                        Some(_) => return self.err("an alloca whose size is not constant"),
                    };
                    let size = self.sized(self.module.size_of(ty))? * count;
                    let align = align.unwrap_or(self.sized(self.module.align_of(ty))?).max(1);
                    if align > 8 {
                        return self.err(format!("an alloca with align {align}: the stack holds nothing aligned to more than 8"));
                    }
                    self.func.slots.push((size as u32, align as u32));
                    let v = self.fresh();
                    self.push(Inst::Frame(v, self.func.slots.len() as u32 - 1, 0));
                    Some(Val::I(v))
                }
                InstKind::Gep { base_ty, ptr, indices } => {
                    let (offset, scaled) = self.gep_offsets(base_ty, indices)?;
                    let mut at = self.int(&Type::Ptr, ptr, Ext::Any)?;
                    for (index_ty, index, size) in scaled {
                        let index = match self.val(index_ty, index)? {
                            Val::Pair(lo, _) => lo,
                            Val::I(v) => self.sext(v, width(index_ty)),
                            _ => return self.err("an index that is no integer"),
                        };
                        let step = self.mul_const(index, size);
                        at = self.bin(Op::Add, at, Rhs::V(step));
                    }
                    Some(Val::I(if offset == 0 { at } else { self.bin(Op::Add, at, Rhs::Imm(offset as u32)) }))
                }
                InstKind::Cast { op, from, value, to } => Some(self.cast(*op, from, value, to)?),
            };
            if let (Some(dst), Some(result)) = (inst.dst, result) {
                let target = self.vals[dst as usize].expect("every local that is defined has registers");
                self.copy(target, result);
                // What is known of the result is known of the local.
                if let (Val::I(to), Val::I(from)) = (target, result) {
                    if self.flags.contains(&from) {
                        self.flags.insert(to);
                    }
                    if self.zeros.contains(&from) {
                        self.zeros.insert(to);
                    }
                }
                if let (Val::Pair(to_lo, to_hi), Val::Pair(from_lo, from_hi)) = (target, result) {
                    if self.zeros.contains(&from_hi) {
                        self.zeros.insert(to_hi);
                    }
                    if self.extended.get(&from_hi) == Some(&from_lo) {
                        self.extended.insert(to_hi, to_lo);
                    }
                }
            }
        }
        Ok(())
    }

    /// The moves of the phis: on each edge into a block with phis, at the end of the block
    /// before it where that block goes nowhere else, and in a block of the edge's own where it
    /// does.
    fn phis(&mut self) -> Res<()> {
        let function = self.function;
        for (to, block) in function.blocks.iter().enumerate() {
            let phis: Vec<_> = block.insts.iter().filter(|inst| matches!(inst.kind, InstKind::Phi { .. })).collect();
            if phis.is_empty() {
                continue;
            }
            let mut froms: Vec<u32> = Vec::new();
            for inst in &phis {
                let InstKind::Phi { incoming, .. } = &inst.kind else { unreachable!() };
                for (_, from) in incoming {
                    if !froms.contains(from) {
                        froms.push(*from);
                    }
                }
            }
            // The blocks the phis name are the blocks that come here, no more and no fewer.
            self.line = phis[0].line;
            for (from, group) in self.groups.iter().enumerate() {
                let comes = group.iter().any(|&b| self.func.blocks[b].term.targets().contains(&to));
                if comes != froms.contains(&(from as u32)) {
                    return self.err("a phi whose blocks are not the blocks that branch to its own");
                }
            }
            for from in froms {
                let sources: Vec<B> =
                    self.groups[from as usize].iter().copied().filter(|&b| self.func.blocks[b].term.targets().contains(&to)).collect();
                for source in sources {
                    let at = if self.func.blocks[source].term == Term::Jump(to) {
                        source
                    } else {
                        let edge = self.new_block(None, source);
                        self.func.blocks[edge].term = Term::Jump(to);
                        self.func.blocks[source].term.retarget(to, edge);
                        edge
                    };
                    self.cur = at;
                    let mut moves = Vec::new();
                    for inst in &phis {
                        let InstKind::Phi { ty, incoming } = &inst.kind else { unreachable!() };
                        self.line = inst.line;
                        let Some((value, _)) = incoming.iter().find(|(_, block)| *block == from) else {
                            return self.err("a phi with no value for one of the blocks before it");
                        };
                        let Some(dst) = inst.dst.and_then(|dst| self.vals[dst as usize]) else { continue };
                        match (dst, self.val(ty, value)?) {
                            (Val::I(d), Val::I(s)) | (Val::F(d), Val::F(s)) | (Val::D(d), Val::D(s)) => moves.push((d, s)),
                            (Val::Pair(dl, dh), Val::Pair(sl, sh)) => {
                                moves.push((dl, sl));
                                moves.push((dh, sh));
                            }
                            _ => unreachable!("a phi between values of two shapes"),
                        }
                    }
                    let insts = sequence(&mut self.func, moves);
                    self.func.blocks[at].insts.extend(insts);
                }
            }
        }
        Ok(())
    }
}

impl Term {
    pub(crate) fn targets(&self) -> Vec<B> {
        match self {
            Term::Jump(to) => vec![*to],
            Term::Br(.., then, otherwise) => vec![*then, *otherwise],
            _ => Vec::new(),
        }
    }

    fn retarget(&mut self, from: B, to: B) {
        match self {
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
}

/// The type of the local an instruction defines.
fn result_type(kind: &InstKind) -> Option<&Type> {
    match kind {
        InstKind::Bin { ty, .. }
        | InstKind::FNeg { ty, .. }
        | InstKind::Select { ty, .. }
        | InstKind::Phi { ty, .. }
        | InstKind::Load { ty, .. } => Some(ty),
        InstKind::ICmp { .. } | InstKind::FCmp { .. } => Some(&Type::Int(1)),
        InstKind::Call { ret, .. } => Some(ret),
        InstKind::Alloca { .. } | InstKind::Gep { .. } => Some(&Type::Ptr),
        InstKind::Cast { to, .. } => Some(to),
        _ => None,
    }
}

fn each_operand(kind: &InstKind, f: &mut impl FnMut(&Value)) {
    match kind {
        InstKind::Bin { a, b, .. } | InstKind::ICmp { a, b, .. } | InstKind::FCmp { a, b, .. } => {
            f(a);
            f(b);
        }
        InstKind::FNeg { a, .. } => f(a),
        InstKind::Select { cond, a, b, .. } => {
            f(cond);
            f(a);
            f(b);
        }
        InstKind::Phi { incoming, .. } => incoming.iter().for_each(|(value, _)| f(value)),
        InstKind::CondBr { cond: value, .. }
        | InstKind::Switch { value, .. }
        | InstKind::Cast { value, .. }
        | InstKind::Ret(Some((_, value)))
        | InstKind::Load { ptr: value, .. } => f(value),
        InstKind::Call { callee, args, .. } => {
            f(callee);
            for (_, value, _) in args {
                f(value);
            }
        }
        InstKind::Store { value, ptr, .. } => {
            f(value);
            f(ptr);
        }
        InstKind::Alloca { count, .. } => {
            if let Some((_, value)) = count {
                f(value);
            }
        }
        InstKind::Gep { ptr, indices, .. } => {
            f(ptr);
            for (_, value) in indices {
                f(value);
            }
        }
        InstKind::Br(_) | InstKind::Ret(None) | InstKind::Unreachable => {}
    }
}

/// Legalizes one function for a processor of these capabilities.
pub fn lower(module: &Module, function: &Function, caps: Caps) -> Result<Func, Error> {
    let count = function.blocks.len();
    let func = Func {
        name: mangle(&function.name),
        global: function.global,
        params: Vec::new(),
        blocks: vec![Block { insts: Vec::new(), term: Term::Unreachable }; count],
        order: (0..count).collect(),
        classes: Vec::new(),
        slots: Vec::new(),
    };
    let locals = function.locals.len();
    let mut lower = Lower {
        module,
        function,
        caps,
        func,
        cur: 0,
        line: function.line,
        vals: vec![None; locals],
        defs: vec![None; locals],
        uses: vec![0; locals],
        flags: HashSet::new(),
        zeros: HashSet::new(),
        extended: HashMap::new(),
        fused: HashSet::new(),
        groups: (0..count).map(|block| vec![block]).collect(),
    };
    if function.varargs {
        return lower.err(format!("@{}: a function that takes a variable number of arguments", function.name));
    }
    for param in &function.params {
        let shape = lower.shape(&param.ty)?;
        let val = lower.new_val(shape);
        lower.vals[param.local as usize] = Some(val);
        lower.func.params.push(if param.attrs.sret { AbiVal::Sret(if let Val::I(v) = val { v } else { 0 }) } else { Lower::abi(val) });
    }
    for (b, block) in function.blocks.iter().enumerate() {
        for (n, inst) in block.insts.iter().enumerate() {
            lower.line = inst.line;
            each_operand(&inst.kind, &mut |value| {
                if let Value::Local(id) = value {
                    lower.uses[*id as usize] += 1;
                }
            });
            let Some(dst) = inst.dst else { continue };
            if lower.defs[dst as usize].is_some() || lower.vals[dst as usize].is_some() {
                return lower.err("a local that is defined twice");
            }
            lower.defs[dst as usize] = Some((b, n));
            match result_type(&inst.kind) {
                Some(Type::Void) | None => {}
                Some(ty) => {
                    let shape = lower.shape(ty)?;
                    lower.vals[dst as usize] = Some(lower.new_val(shape));
                }
            }
        }
    }
    // A comparison of 32 bits that only the branch of its own block reads sets the branch's
    // condition and makes no value.
    for (b, block) in function.blocks.iter().enumerate() {
        if let Some(InstKind::CondBr { cond: Value::Local(id), .. }) = block.insts.last().map(|inst| &inst.kind)
            && lower.uses[*id as usize] == 1
            && let Some((at, place)) = lower.defs[*id as usize]
            && at == b
            && let InstKind::ICmp { ty, .. } = &block.insts[place].kind
            && !matches!(ty, Type::Int(33..))
        {
            lower.fused.insert(*id);
        }
    }
    for block in 0..count {
        lower.block(block)?;
    }
    lower.phis()?;
    let mut func = lower.func;
    crate::lir::join_moves(&mut func);
    remove_dead(&mut func);
    Ok(func)
}
