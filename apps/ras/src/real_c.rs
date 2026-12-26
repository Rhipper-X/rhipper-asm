//! The functions of a `PlayStation` BIOS as functions of C: with parameters, a result and locals
//! in place of the processor's registers and its stack, in the console's own 32 bits, so that the
//! console's compiler makes the function again of them (`ras port --kernel-c`, the `real`
//! directory).
//!
//! It starts from the lift at the machine level, whose control flow is solved (delay slots, jump
//! tables), and follows every register and every word of a function's frame as a value. What a
//! function takes and gives is found over all of them together: a register read before it is
//! written is a parameter, `v0` is a result. A function that does what C has no words for (the
//! registers of the coprocessors, a system call, a jump of its own) is [`Kept`]: its machine code
//! stays, and the others call it as they would any.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ra_asm_ir::{
    BinOp, Block, BlockId, Callee, Cast, FnType, Function, ICond, Inst, Instruction, Module, Operand, Terminator, Type, ValueId,
};

const SP: u8 = 29;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const RA: u8 = 31;

/// Whether a function gives the register back as it found it.
fn saved(register: u8) -> bool {
    matches!(register, 16..=23 | 28 | 30 | 31)
}

/// What is followed through a function: a register, or the word at an offset from the stack
/// pointer it was entered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Var {
    Register(u8),
    Slot(i32),
}

/// A value of 32 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    Const(i32),
    /// The stack pointer at the entry, and so many bytes more.
    Stack(i32),
    /// What the variable held at the entry.
    Entry(Var),
    /// What a call left in a register that is not its result.
    Lost(u8, u32),
    Local(ValueId),
}

/// What a function takes and gives, as far as the rounds have found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Signature {
    pub params: usize,
    pub returns: bool,
    /// What it takes is known though its machine code stays: a call of a BIOS function by number.
    pub known: bool,
    /// The name of that BIOS function.
    pub calls: Option<&'static str>,
    /// It takes as many more as it is given.
    pub variadic: bool,
    /// Its machine code stays; what it takes is what a caller has ready.
    pub kept: Option<String>,
}

/// What is known of a function from the last time it was gone through: values the graph's loops
/// hide until it is gone through once.
#[derive(Default)]
struct Facts {
    at: HashMap<(usize, Var), Value>,
    dead: HashSet<(usize, usize)>,
    /// The words of the frame that are memory: reached a byte at a time, or by an address.
    memory: BTreeSet<i32>,
    escaped: Option<i32>,
    /// The arguments from this offset on are memory: the address of one is taken.
    arguments: Option<i32>,
    /// The registers' arguments that are stored where the stack has room for them.
    homed: BTreeSet<i32>,
    /// The words of the frame that are reached a part at a time.
    parts: BTreeSet<i32>,
    /// The offset past the last word of the arguments that is memory.
    highest: i32,
    /// The function goes through as many arguments as it was given, from this offset on.
    variadic: Option<i32>,
    saves: BTreeSet<i32>,
    lowest: i32,
}

impl Facts {
    /// Which words of the frame are memory, and which variables.
    fn frame(&self) -> (BTreeSet<i32>, Option<i32>, Option<i32>, BTreeSet<i32>) {
        (self.memory.clone(), self.escaped, self.arguments, self.saves.clone())
    }

    /// How much of the frame's top only keeps the caller's registers, which the compiler sees to
    /// itself: with it a function would take that much more of a thread's stack than it did.
    fn saved(&self) -> i32 {
        // An odd number of them leaves a word above.
        let first = if self.saves.contains(&-4) || self.memory.contains(&-4) { 4 } else { 8 };
        let count = (0..).take_while(|n| self.saves.contains(&-(first + 4 * n))).count();
        if count == 0 { 0 } else { first - 4 + 4 * i32::try_from(count).unwrap_or(0) }
    }
}

pub(crate) struct Real {
    pub function: Function,
    pub params: usize,
    pub returns: bool,
    pub variadic: bool,
}

/// What the ROM has at an address.
type Words<'a> = &'a dyn Fn(u64) -> Option<u32>;

struct Builder<'a> {
    from: &'a Function,
    names: &'a [String],
    signatures: &'a HashMap<String, Signature>,
    words: Words<'a>,
    facts: &'a mut Facts,
    changed: bool,
    /// Where a word was read, and what is a value and so many bytes more: how a jump table's
    /// place is told.
    loaded: HashMap<ValueId, Value>,
    sums: HashMap<ValueId, (Value, i32)>,
    /// The words of the arguments that are memory, and where those without a name start.
    args: ValueId,
    more: Option<ValueId>,
    /// The value asked for is given to a function or put into memory.
    gives: bool,
    out: Function,
    /// The blocks in the order they are gone through, and each one's place in it.
    order: Vec<usize>,
    before: Vec<Vec<usize>>,
    held: Vec<HashMap<Var, Value>>,
    entered: HashMap<(usize, Var), Value>,
    phis: Vec<(usize, Var, ValueId)>,
    filled: usize,
    /// The joins the stack pointer was followed through.
    stacks: Vec<usize>,
    /// The blocks gone through.
    done: Vec<bool>,
    /// What each return leaves in the registers its caller keeps.
    left: Vec<Value>,
    /// The values of the original's, by its number.
    values: HashMap<ValueId, Value>,
    /// Those extended with zeros, where that is not the word itself again.
    unsigned: HashSet<ValueId>,
    wide: HashSet<ValueId>,
    pointers: HashMap<ValueId, Place>,
    entries: BTreeMap<Var, ValueId>,
    /// The comparison a word of one bit was made of, and what a product is the product of.
    truths: HashMap<ValueId, Value>,
    tests: HashMap<ValueId, (ICond, Type, Operand, Operand)>,
    products: HashMap<ValueId, (ValueId, i32)>,
    /// Values with no meaning in C: what each is.
    bad: HashMap<ValueId, Value>,
    frame: ValueId,
    code: Vec<Vec<Instruction>>,
    ends: Vec<Terminator>,
    address: Option<u64>,
}

#[derive(Clone, Copy)]
enum Place {
    Register(u8),
    Memory(Value),
    Gp,
    /// A register of coprocessor 0, and one of the geometry coprocessor: 32 of data, 32 of control.
    System(u8),
    Geometry(u8),
}

type Fallible<T> = Result<T, String>;

impl Builder<'_> {
    fn emit(&mut self, block: usize, inst: Inst, hint: &str) -> Option<ValueId> {
        let ty = inst.result_type();
        let result = (ty != Type::Void).then(|| self.out.new_value(hint, ty));
        self.code[block].push(Instruction { result, inst, address: self.address });
        result
    }

    fn read(&mut self, block: usize, var: Var) -> Value {
        if let Some(&value) = self.held[block].get(&var) {
            return value;
        }
        let value = self.enter(block, var);
        self.held[block].insert(var, value);
        value
    }

    /// The value of `var` where `block` starts.
    fn enter(&mut self, block: usize, var: Var) -> Value {
        // Along a line of blocks without a join, without going as deep as the line is long.
        let mut line = Vec::new();
        let mut at = block;
        let value = loop {
            if let Some(&value) = self.entered.get(&(at, var)) {
                break value;
            }
            if let Some(&value) = self.facts.at.get(&(at, var)) {
                break value;
            }
            // A loop nothing leads to any more.
            if line.contains(&at) {
                break Value::Entry(var);
            }
            line.push(at);
            let before: Vec<usize> = self.before[at].iter().copied().filter(|&b| !self.facts.dead.contains(&(b, at))).collect();
            match before[..] {
                [] => break Value::Entry(var),
                [one] => {
                    if let Some(&value) = self.held[one].get(&var) {
                        break value;
                    }
                    at = one;
                }
                // The stack pointer is one value wherever paths join, or the function is none of C:
                // `join` sees to it.
                _ if var == Var::Register(SP) => {
                    self.stacks.push(at);
                    match before.iter().copied().find(|&b| self.done[b]) {
                        Some(from) => break self.read(from, var),
                        None => break Value::Entry(var),
                    }
                }
                _ => {
                    let hint = match var {
                        Var::Register(r) => crate::kernel_c::register(r).to_owned(),
                        Var::Slot(at) => format!("local_{:x}", at.unsigned_abs()),
                    };
                    let phi = self.out.new_value(&hint, Type::I32);
                    self.phis.push((at, var, phi));
                    break Value::Local(phi);
                }
            }
        };
        for at in line {
            self.entered.insert((at, var), value);
        }
        value
    }

    fn write(&mut self, block: usize, var: Var, value: Value) {
        self.held[block].insert(var, value);
    }

    fn operand(&mut self, block: usize, value: Value) -> Operand {
        match value {
            Value::Const(n) => Operand::Int(i128::from(n)),
            Value::Local(v) => Operand::Local(v),
            // Past the frame, and not given to anybody: the end of an array in it, that a loop
            // counts to. What the array is it does not say, so all of the frame is memory.
            Value::Stack(at) if at >= 0 && !self.gives && !self.walks(at) => {
                if self.facts.escaped != Some(i32::MIN) {
                    self.facts.escaped = Some(i32::MIN);
                    self.changed = true;
                }
                let lowest = self.facts.lowest.min(-4);
                let start = self.frame_address(block, lowest, true);
                let past = i128::from(at - lowest);
                let sum = Inst::Bin { op: BinOp::Add, ty: Type::I32, lhs: start, rhs: Operand::Int(past) };
                Operand::Local(self.emit(block, sum, "end").expect("a sum is a value"))
            }
            Value::Stack(at) if at >= 0 => {
                if self.facts.arguments.is_none_or(|lowest| at < lowest) {
                    self.facts.arguments = Some(at);
                    self.changed = true;
                }
                self.frame_address(block, at, true)
            }
            Value::Stack(at) => {
                if self.facts.escaped.is_none_or(|lowest| at < lowest) {
                    self.facts.escaped = Some(at);
                    self.changed = true;
                }
                self.frame_address(block, at, true)
            }
            Value::Entry(Var::Register(r @ 4..=7)) if self.facts.variadic.is_some_and(|first| i32::from(r - A0) * 4 >= first) => {
                let ptr = self.frame_address(block, i32::from(r - A0) * 4, false);
                let load = Inst::Load { ty: Type::I32, ptr, align: 4, volatile: false };
                Operand::Local(self.emit(block, load, "arg").expect("a load is a value"))
            }
            Value::Entry(var) => {
                if let Some(&v) = self.entries.get(&var) {
                    return Operand::Local(v);
                }
                let hint = match var {
                    Var::Register(r) => crate::kernel_c::register(r).to_owned(),
                    Var::Slot(at) => format!("arg{}", at / 4),
                };
                let v = self.out.new_value(&hint, Type::I32);
                self.entries.insert(var, v);
                let parameter = matches!(var, Var::Register(4..=7)) || matches!(var, Var::Slot(at) if at >= 16);
                if !parameter {
                    self.bad.insert(v, value);
                }
                Operand::Local(v)
            }
            Value::Lost(..) => {
                let v = self.out.new_value("lost", Type::I32);
                self.bad.insert(v, value);
                Operand::Local(v)
            }
        }
    }

    /// Whether the function goes through its arguments from this one on.
    fn walks(&self, at: i32) -> bool {
        matches!(at, 4 | 8) && (at..16).step_by(4).all(|at| self.facts.homed.contains(&at))
            || self.facts.variadic.is_some_and(|first| at >= first)
    }

    fn given(&mut self, block: usize, value: Value) -> Operand {
        self.gives = true;
        let operand = self.operand(block, value);
        self.gives = false;
        operand
    }

    /// The address of the frame's byte at `at` from the stack pointer of the entry.
    fn frame_address(&mut self, block: usize, at: i32, integer: bool) -> Operand {
        if let Some(first) = self.facts.variadic.filter(|&first| at >= first) {
            let more = match self.more {
                Some(more) => more,
                None => {
                    let more = self.out.new_value("more", Type::I32);
                    self.more = Some(more);
                    more
                }
            };
            let mut value = Operand::Local(more);
            if at > first {
                let sum = Inst::Bin { op: BinOp::Add, ty: Type::I32, lhs: value, rhs: Operand::Int(i128::from(at - first)) };
                value = Operand::Local(self.emit(block, sum, "at").expect("a sum is a value"));
            }
            if integer {
                return value;
            }
            let cast = Inst::Cast { cast: Cast::IntToPtr, from: Type::I32, value, to: Type::Ptr };
            return Operand::Local(self.emit(block, cast, "p").expect("a pointer is a value"));
        }
        if at < self.facts.lowest {
            self.facts.lowest = at;
            self.changed = true;
        }
        if at >= 0 && self.facts.highest < (at & !3) + 4 {
            self.facts.highest = (at & !3) + 4;
            self.changed = true;
        }
        let (of, from) = if at >= 0 { (self.args, 0) } else { (self.frame, self.facts.lowest) };
        let indices = vec![(Type::I32, Operand::Int(i128::from(at - from)))];
        let gep = Inst::Gep { base_ty: Type::I8, ptr: Operand::Local(of), indices, inbounds: true };
        let pointer = self.emit(block, gep, "local").expect("an address is a value");
        if !integer {
            return Operand::Local(pointer);
        }
        let cast = Inst::Cast { cast: Cast::PtrToInt, from: Type::Ptr, value: Operand::Local(pointer), to: Type::I32 };
        Operand::Local(self.emit(block, cast, "at").expect("an address is a value"))
    }

    fn value(&self, operand: &Operand) -> Fallible<Value> {
        Ok(match operand {
            Operand::Int(n) => Value::Const(*n as i32),
            Operand::Local(v) => {
                *self.values.get(v).ok_or_else(|| format!("the value {} is of no kind known", self.from.value_name(*v)))?
            }
            Operand::Undef | Operand::Zero => Value::Const(0),
            other => return Err(format!("the operand {other:?}")),
        })
    }

    fn pointer(&self, operand: &Operand) -> Fallible<Place> {
        match operand {
            Operand::Local(v) => self.pointers.get(v).copied().ok_or_else(|| "a pointer of no kind known".to_owned()),
            Operand::Address { global, .. } | Operand::Global(global) if global == "ra_gp" => Ok(Place::Gp),
            Operand::Address { global, offset } if global == "ra_cop0" => Ok(Place::System((offset / 8) as u8)),
            Operand::Address { global, offset } if global == "ra_gte" => Ok(Place::Geometry((offset / 4) as u8)),
            Operand::Global(global) if global == "ra_cop0" => Ok(Place::System(0)),
            Operand::Global(global) if global == "ra_gte" => Ok(Place::Geometry(0)),
            Operand::Address { global, .. } | Operand::Global(global) => Err(format!("the global {global}")),
            other => Err(format!("a pointer {other:?}")),
        }
    }

    /// Whether the word of the frame at `at` is a variable of its own.
    fn slot(&self, at: i32) -> bool {
        at % 4 == 0
            && (self.facts.saves.contains(&at)
                || !self.facts.memory.contains(&at)
                    && if at >= 0 { &self.facts.arguments } else { &self.facts.escaped }.is_none_or(|escaped| at < escaped))
    }

    fn load(&mut self, block: usize, ty: &Type, place: Place, hint: &str) -> Fallible<Value> {
        match place {
            Place::Register(r) => Ok(self.read(block, Var::Register(r))),
            Place::Gp => Ok(self.held[0].get(&Var::Register(28)).copied().unwrap_or(Value::Entry(Var::Register(28)))),
            // Each instruction of a coprocessor looks first whether it is on.
            Place::System(_) if self.address.and_then(self.words).is_some_and(|word| word >> 21 != 0x200) => Ok(Value::Const(-1)),
            Place::System(n) => Ok(Value::Local(self.intrinsic(block, "MFC0", &[Operand::Int(n.into())], hint))),
            Place::Geometry(n @ 32..) => Ok(Value::Local(self.intrinsic(block, "CFC2", &[Operand::Int((n - 32).into())], hint))),
            Place::Geometry(n) => Ok(Value::Local(self.intrinsic(block, "MFC2", &[Operand::Int(n.into())], hint))),
            Place::Memory(Value::Stack(at)) => {
                if *ty == Type::I32 && self.slot(at) {
                    return Ok(self.read(block, Var::Slot(at)));
                }
                if at >= 0 && self.slot(at & !3) {
                    // A part of an argument.
                    let word = self.read(block, Var::Slot(at & !3));
                    let word = self.operand(block, word);
                    let shift = Inst::Bin { op: BinOp::LShr, ty: Type::I32, lhs: word, rhs: Operand::Int(i128::from(at % 4 * 8)) };
                    let part = Operand::Local(self.emit(block, shift, "part").expect("a shift is a value"));
                    let cast = Inst::Cast { cast: Cast::Trunc, from: Type::I32, value: part, to: ty.clone() };
                    return Ok(Value::Local(self.emit(block, cast, hint).expect("a cast is a value")));
                }
                self.in_memory(at, ty)?;
                let ptr = self.frame_address(block, at, false);
                let load = Inst::Load { ty: ty.clone(), ptr, align: 1, volatile: false };
                Ok(Value::Local(self.emit(block, load, hint).expect("a load is a value")))
            }
            Place::Memory(at) => {
                let ptr = self.memory(block, at);
                let load = Inst::Load { ty: ty.clone(), ptr, align: 4, volatile: true };
                let v = self.emit(block, load, hint).expect("a load is a value");
                self.loaded.insert(v, at);
                Ok(Value::Local(v))
            }
        }
    }

    /// A word of the header for what C has none for: an instruction of a coprocessor, a system
    /// call.
    fn intrinsic(&mut self, block: usize, name: &str, args: &[Operand], hint: &str) -> ValueId {
        let fn_ty = FnType::new(Type::I32, vec![Type::I32; args.len()]);
        let args = args.iter().map(|a| (Type::I32, a.clone())).collect();
        self.emit(block, Inst::Call { fn_ty, callee: Callee::Direct(name.to_owned()), args, tail: false }, hint).expect("it has a result")
    }

    fn order_of(&mut self, block: usize, name: &str, args: &[Operand]) {
        let fn_ty = FnType::new(Type::Void, vec![Type::I32; args.len()]);
        let args = args.iter().map(|a| (Type::I32, a.clone())).collect();
        self.emit(block, Inst::Call { fn_ty, callee: Callee::Direct(name.to_owned()), args, tail: false }, "");
    }

    fn in_memory(&mut self, at: i32, ty: &Type) -> Fallible<()> {
        let word = at & !3;
        if self.facts.memory.insert(word) {
            self.changed = true;
        }
        if *ty != Type::I32 {
            self.facts.parts.insert(word);
        }
        Ok(())
    }

    fn memory(&mut self, block: usize, at: Value) -> Operand {
        let value = self.operand(block, at);
        let cast = Inst::Cast { cast: Cast::IntToPtr, from: Type::I32, value, to: Type::Ptr };
        Operand::Local(self.emit(block, cast, "p").expect("a pointer is a value"))
    }

    fn store(&mut self, block: usize, ty: &Type, value: &Operand, place: Place) -> Fallible<()> {
        match place {
            Place::Register(0) => Ok(()),
            Place::Register(r) => {
                let value = self.value(value)?;
                self.write(block, Var::Register(r), value);
                Ok(())
            }
            Place::Gp => {
                // Given back as it was.
                if self.value(value)? == Value::Entry(Var::Register(28)) { Ok(()) } else { Err("it sets gp".to_owned()) }
            }
            Place::System(n) => {
                let value = self.value(value)?;
                let value = self.operand(block, value);
                self.order_of(block, "MTC0", &[Operand::Int(n.into()), value]);
                Ok(())
            }
            Place::Geometry(n) => {
                let value = self.value(value)?;
                let value = self.operand(block, value);
                let (name, n) = if n >= 32 { ("CTC2", n - 32) } else { ("MTC2", n) };
                self.order_of(block, name, &[Operand::Int(n.into()), value]);
                Ok(())
            }
            Place::Memory(Value::Stack(at)) => {
                let value = self.value(value)?;
                if *ty == Type::I32 && (0..16).contains(&at) && value == Value::Entry(Var::Register(A0 + (at / 4) as u8)) {
                    if self.facts.homed.insert(at) {
                        self.changed = true;
                    }
                    if self.facts.variadic.is_some_and(|first| at >= first) {
                        return Ok(());
                    }
                }
                if *ty == Type::I32 && at % 4 == 0 && at < 0 {
                    let save = matches!(value, Value::Entry(Var::Register(r)) if saved(r));
                    if save && self.facts.saves.insert(at) {
                        self.facts.memory.remove(&at);
                        self.changed = true;
                    } else if self.facts.saves.contains(&at) && self.facts.parts.contains(&at) {
                        return Err("a register is kept where something else is".to_owned());
                    }
                }
                if *ty == Type::I32 && self.slot(at) {
                    self.write(block, Var::Slot(at), value);
                    return Ok(());
                }
                self.in_memory(at, ty)?;
                let ptr = self.frame_address(block, at, false);
                let value = self.given(block, value);
                self.emit(block, Inst::Store { ty: ty.clone(), value, ptr, align: 1, volatile: false }, "");
                Ok(())
            }
            Place::Memory(at) => {
                let value = self.value(value)?;
                let value = self.given(block, value);
                let ptr = self.memory(block, at);
                self.emit(block, Inst::Store { ty: ty.clone(), value, ptr, align: 4, volatile: true }, "");
                Ok(())
            }
        }
    }

    fn is_wide(&self, operand: &Operand) -> bool {
        matches!(operand, Operand::Local(v) if self.wide.contains(v))
    }

    fn is_unsigned(&self, operand: &Operand) -> bool {
        matches!(operand, Operand::Local(v) if self.unsigned.contains(v))
    }

    fn instruction(&mut self, block: usize, i: &Instruction) -> Fallible<()> {
        let result = i.result;
        let hint = result.map(|v| self.from.value_name(v).split('.').next().unwrap_or("v").to_owned()).unwrap_or_default();
        let set = |me: &mut Self, value: Value| {
            me.values.insert(result.expect("the instruction has a value"), value);
        };
        match &i.inst {
            Inst::Gep { base_ty: Type::Named(name), indices, .. } if name == "State" => {
                let [(_, Operand::Int(0)), (_, Operand::Int(0)), (_, Operand::Int(n))] = indices[..] else {
                    return Err("a part of the state that is no register".to_owned());
                };
                self.pointers.insert(result.expect("an address is a value"), Place::Register(n as u8));
            }
            Inst::Load { ty, ptr, .. } => {
                let place = self.pointer(ptr)?;
                let value = self.load(block, ty, place, &hint)?;
                set(self, value);
            }
            Inst::Store { ty, value, ptr, .. } => {
                let place = self.pointer(ptr)?;
                self.store(block, ty, value, place)?;
            }
            Inst::Cast { cast, from, value, to } => {
                let result = result.expect("a cast is a value");
                match (cast, from, to) {
                    (Cast::IntToPtr, ..) => {
                        if matches!(value, Operand::Address { .. }) {
                            let place = self.pointer(value)?;
                            self.pointers.insert(result, place);
                        } else {
                            let at = self.value(value)?;
                            self.pointers.insert(result, Place::Memory(at));
                        }
                    }
                    (Cast::Trunc, Type::Int(64), Type::Int(32)) if self.is_wide(value) => {
                        let value = self.value(value)?;
                        let value = self.operand(block, value);
                        let inst = Inst::Cast { cast: Cast::Trunc, from: Type::I64, value, to: Type::I32 };
                        let v = self.emit(block, inst, &hint).expect("a cast is a value");
                        self.values.insert(result, Value::Local(v));
                    }
                    (Cast::Trunc | Cast::SExt, Type::Int(64 | 32), Type::Int(64 | 32)) => {
                        let value = self.value(value)?;
                        self.values.insert(result, value);
                    }
                    (Cast::ZExt, Type::Int(32), Type::Int(64)) => {
                        let same = matches!(self.value(value)?, Value::Const(0..));
                        let value = self.value(value)?;
                        self.values.insert(result, value);
                        if !same {
                            self.unsigned.insert(result);
                        }
                    }
                    (Cast::Trunc | Cast::SExt | Cast::ZExt, from, to) => {
                        let value = self.value(value)?;
                        let (from, to) = (
                            if *from == Type::I64 { Type::I32 } else { from.clone() },
                            if *to == Type::I64 { Type::I32 } else { to.clone() },
                        );
                        if let Value::Const(n) = value {
                            let n = match (cast, &from, &to) {
                                (Cast::Trunc, _, Type::Int(8)) => i32::from(n as u8),
                                (Cast::Trunc, _, Type::Int(16)) => i32::from(n as u16),
                                (Cast::SExt, Type::Int(8), _) => i32::from(n as i8),
                                (Cast::SExt, Type::Int(16), _) => i32::from(n as i16),
                                _ => n,
                            };
                            self.values.insert(result, Value::Const(n));
                            return Ok(());
                        }
                        let truth = from == Type::I1 && *cast == Cast::ZExt;
                        let was = value;
                        let value = self.operand(block, value);
                        let v = self.emit(block, Inst::Cast { cast: *cast, from, value, to }, &hint).expect("a cast is a value");
                        if truth {
                            self.truths.insert(v, was);
                        }
                        self.values.insert(result, Value::Local(v));
                    }
                    _ => return Err(format!("a cast {}", cast.name())),
                }
            }
            Inst::Bin { op, ty, lhs, rhs } => self.sum(block, *op, ty, lhs, rhs, result.expect("a sum is a value"), &hint)?,
            Inst::ICmp { cond, ty, lhs, rhs } => {
                if *ty == Type::I64
                    && !matches!(cond, ICond::Eq | ICond::Ne)
                    && (self.is_unsigned(lhs) || self.is_unsigned(rhs) || self.is_wide(lhs) || self.is_wide(rhs))
                {
                    return Err("a comparison of 64 bits".to_owned());
                }
                let (a, b) = (self.value(lhs)?, self.value(rhs)?);
                if let (Value::Const(a), Value::Const(b)) = (a, b) {
                    let (x, y) = (a.cast_unsigned(), b.cast_unsigned());
                    let holds = match cond {
                        ICond::Eq => a == b,
                        ICond::Ne => a != b,
                        ICond::Ugt => x > y,
                        ICond::Uge => x >= y,
                        ICond::Ult => x < y,
                        ICond::Ule => x <= y,
                        ICond::Sgt => a > b,
                        ICond::Sge => a >= b,
                        ICond::Slt => a < b,
                        ICond::Sle => a <= b,
                    };
                    set(self, Value::Const(i32::from(holds)));
                    return Ok(());
                }
                // The comparison of a comparison with nothing is that comparison, or its opposite.
                if let ((Value::Local(v), Value::Const(0)) | (Value::Const(0), Value::Local(v)), ICond::Eq | ICond::Ne) = ((a, b), cond)
                    && let Some(&truth) = self.truths.get(&v)
                {
                    if *cond == ICond::Ne {
                        set(self, truth);
                        return Ok(());
                    }
                    if let Value::Local(t) = truth
                        && let Some((cond, ty, lhs, rhs)) = self.tests.get(&t).cloned()
                    {
                        let not = opposite(cond);
                        let test = (not, ty.clone(), lhs.clone(), rhs.clone());
                        let v = self.emit(block, Inst::ICmp { cond: not, ty, lhs, rhs }, &hint).expect("a comparison is a value");
                        self.tests.insert(v, test);
                        set(self, Value::Local(v));
                        return Ok(());
                    }
                }
                let (lhs, rhs) = (self.operand(block, a), self.operand(block, b));
                let ty = if *ty == Type::I64 { Type::I32 } else { ty.clone() };
                let test = (*cond, ty.clone(), lhs.clone(), rhs.clone());
                let v = self.emit(block, Inst::ICmp { cond: *cond, ty, lhs, rhs }, &hint).expect("a comparison is a value");
                self.tests.insert(v, test);
                set(self, Value::Local(v));
            }
            Inst::Select { cond, ty, then, els } => {
                let (cond, then, els) = (self.value(cond)?, self.value(then)?, self.value(els)?);
                let value = match cond {
                    Value::Const(n) => {
                        if n & 1 != 0 {
                            then
                        } else {
                            els
                        }
                    }
                    _ if then == els => then,
                    _ => {
                        let (cond, then, els) = (self.operand(block, cond), self.operand(block, then), self.operand(block, els));
                        let ty = if *ty == Type::I64 { Type::I32 } else { ty.clone() };
                        Value::Local(self.emit(block, Inst::Select { cond, ty, then, els }, &hint).expect("a choice is a value"))
                    }
                };
                set(self, value);
            }
            // The count of leading zeros is the geometry coprocessor's.
            Inst::Call { callee: Callee::Direct(name), args, .. } if name == "llvm.ctlz.i32" => {
                let value = self.value(&args.first().ok_or("a count of nothing")?.1)?;
                let value = self.operand(block, value);
                let zeros = self.intrinsic(block, "CLZ", &[value], &hint);
                set(self, Value::Local(zeros));
            }
            Inst::Call { callee: Callee::Direct(name), args, .. } => self.call(block, name, args)?,
            other => return Err(format!("the instruction {other:?}").chars().take(60).collect()),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn sum(&mut self, block: usize, op: BinOp, ty: &Type, lhs: &Operand, rhs: &Operand, result: ValueId, hint: &str) -> Fallible<()> {
        if *ty == Type::I64 && op == BinOp::Mul {
            let mut sides = Vec::new();
            for side in [lhs, rhs] {
                let cast = if self.is_unsigned(side) { Cast::ZExt } else { Cast::SExt };
                let value = self.value(side)?;
                let value = self.operand(block, value);
                let inst = Inst::Cast { cast, from: Type::I32, value, to: Type::I64 };
                sides.push(Operand::Local(self.emit(block, inst, "x").expect("a cast is a value")));
            }
            let inst = Inst::Bin { op, ty: Type::I64, lhs: sides[0].clone(), rhs: sides[1].clone() };
            let v = self.emit(block, inst, hint).expect("a product is a value");
            self.values.insert(result, Value::Local(v));
            self.wide.insert(result);
            return Ok(());
        }
        if self.is_wide(lhs) {
            let (BinOp::LShr, Operand::Int(n)) = (op, rhs) else { return Err("arithmetic of 64 bits".to_owned()) };
            let value = self.value(lhs)?;
            let lhs = self.operand(block, value);
            let v = self.emit(block, Inst::Bin { op, ty: Type::I64, lhs, rhs: Operand::Int(*n) }, hint).expect("a shift is a value");
            self.values.insert(result, Value::Local(v));
            self.wide.insert(result);
            return Ok(());
        }
        if self.is_wide(rhs) || *ty == Type::I64 && !matches!(op, BinOp::And | BinOp::Or | BinOp::Xor) {
            return Err(format!("a {} of 64 bits", op.name()));
        }
        let (mut a, b) = (self.value(lhs)?, self.value(rhs)?);
        if let (BinOp::Shl, Value::Entry(Var::Register(4..=7) | Var::Slot(16..)), Value::Const(1..)) = (op, a, b)
            && let Operand::Local(v) = self.operand(block, a)
        {
            a = Value::Local(v);
        }
        let folded = match (op, a, b) {
            (_, Value::Const(a), Value::Const(b)) => match op {
                BinOp::Add => Some(a.wrapping_add(b)),
                BinOp::Sub => Some(a.wrapping_sub(b)),
                BinOp::And => Some(a & b),
                BinOp::Or => Some(a | b),
                BinOp::Xor => Some(a ^ b),
                BinOp::Shl if (0..32).contains(&b) => Some(a.wrapping_shl(b.cast_unsigned())),
                BinOp::LShr if (0..32).contains(&b) => Some((a.cast_unsigned() >> b).cast_signed()),
                BinOp::AShr if (0..32).contains(&b) => Some(a >> b),
                _ => None,
            }
            .map(Value::Const),
            (BinOp::Add, Value::Stack(at), Value::Const(n)) | (BinOp::Add, Value::Const(n), Value::Stack(at)) => {
                Some(Value::Stack(at.wrapping_add(n)))
            }
            (BinOp::Sub, Value::Stack(at), Value::Const(n)) => Some(Value::Stack(at.wrapping_sub(n))),
            (BinOp::Add | BinOp::Sub | BinOp::Or | BinOp::Xor | BinOp::Shl | BinOp::LShr | BinOp::AShr, a, Value::Const(0)) => Some(a),
            (BinOp::Add | BinOp::Or | BinOp::Xor, Value::Const(0), b) => Some(b),
            // The stack is aligned to eight.
            (BinOp::And, Value::Stack(at), Value::Const(mask @ 0..=7)) => Some(Value::Const(at & mask)),
            (BinOp::And, Value::Stack(at), Value::Const(mask @ (-8 | -4))) => Some(Value::Stack(at & mask)),
            // An address rounded down to more than the stack is aligned to: the function left room
            // below it, which nothing else in it may name.
            (BinOp::And, Value::Stack(at), Value::Const(mask))
                if mask < 0 && at < 0 && mask.wrapping_neg().cast_unsigned().is_power_of_two() =>
            {
                let room = at.saturating_add(mask) & !3;
                if room < self.facts.lowest {
                    self.facts.lowest = room;
                    self.changed = true;
                }
                None
            }
            (BinOp::And, _, Value::Const(0)) | (BinOp::And, Value::Const(0), _) => Some(Value::Const(0)),
            _ => None,
        };
        if let Some(value) = folded {
            self.values.insert(result, value);
            return Ok(());
        }
        // A product by a constant, which the compiler of the time wrote as shifts and sums.
        let of = |me: &Self, value: Value| match value {
            Value::Local(v) => Some(me.products.get(&v).copied().unwrap_or((v, 1))),
            _ => None,
        };
        let product = match (op, of(self, a), of(self, b), b) {
            (BinOp::Shl, Some((v, by)), _, Value::Const(n @ 0..=30)) => by.checked_mul(1 << n).map(|by| (v, by)),
            (BinOp::Add, Some((v, x)), Some((w, y)), _) if v == w => x.checked_add(y).map(|by| (v, by)),
            (BinOp::Sub, Some((v, x)), Some((w, y)), _) if v == w => x.checked_sub(y).map(|by| (v, by)),
            _ => None,
        }
        .filter(|&(_, by)| by > 0);
        if let Some((v, by)) = product
            && by.count_ones() > 1
        {
            let (lhs, rhs) = (Operand::Local(v), Operand::Int(i128::from(by)));
            let out = self.emit(block, Inst::Bin { op: BinOp::Mul, ty: Type::I32, lhs, rhs }, hint).expect("a product is a value");
            self.values.insert(result, Value::Local(out));
            self.products.insert(out, (v, by));
            return Ok(());
        }
        let (lhs, rhs) = (self.operand(block, a), self.operand(block, b));
        let ty = if *ty == Type::I64 { Type::I32 } else { ty.clone() };
        let v = self.emit(block, Inst::Bin { op, ty, lhs, rhs }, hint).expect("a sum is a value");
        if let Some(product) = product {
            self.products.insert(v, product);
        }
        match (op, a, b) {
            (BinOp::Add, a, Value::Const(n)) | (BinOp::Add, Value::Const(n), a) => {
                self.sums.insert(v, (a, n));
            }
            _ => {}
        }
        self.values.insert(result, Value::Local(v));
        Ok(())
    }

    fn call(&mut self, block: usize, name: &str, args: &[(Type, Operand)]) -> Fallible<()> {
        let mut target = None;
        let callee = match name {
            "ra_call" => {
                let value = self.value(&args.get(1).ok_or("a call of nothing")?.1)?;
                if let Value::Const(at) = value
                    && let at = u64::from(at.cast_unsigned())
                    && self.from.address.is_some_and(|here| segment(here) == segment(at))
                    && let Some(known) = self.names.iter().find(|n| n.ends_with(&format!("F_{at:08x}")))
                {
                    known.clone()
                } else {
                    target = Some(value);
                    String::new()
                }
            }
            "ra_trap" => {
                self.emit(
                    block,
                    Inst::Call {
                        fn_ty: FnType::new(Type::Void, vec![]),
                        callee: Callee::Direct("trap".to_owned()),
                        args: vec![],
                        tail: false,
                    },
                    "",
                );
                return Ok(());
            }
            "ra_psx_jump" => {
                let table = self.value(&args.get(1).ok_or("a jump to nothing")?.1)?;
                if let Value::Const(at) = table
                    && !matches!(at, 0xa0 | 0xb0 | 0xc0)
                {
                    // The start of a program.
                    let fn_ty = FnType::new(Type::Void, vec![]);
                    let callee = Callee::Indirect(self.memory(block, table));
                    self.emit(block, Inst::Call { fn_ty, callee, args: vec![], tail: false }, "");
                    return Ok(());
                }
                let number = self.read(block, Var::Register(9));
                return Err(match (table, number) {
                    (Value::Const(table), Value::Const(number)) => format!("bios:{table}:{number}"),
                    _ => "a call of the BIOS by its number".to_owned(),
                });
            }
            "ra_psx_exception" | "ra_bios_syscall" => {
                if name == "ra_psx_exception" && self.value(&args.get(1).ok_or("an exception of no kind")?.1)? == Value::Const(9) {
                    return Ok(());
                }
                let mut given = Vec::new();
                // Only the change of a thread takes a second word.
                let number = self.read(block, Var::Register(A0));
                for r in [A0, A0 + 1] {
                    let value = self.read(block, Var::Register(r));
                    if r != A0 && matches!(number, Value::Const(0..=2)) {
                        given.push(Operand::Int(0));
                        continue;
                    }
                    given.push(if matches!(value, Value::Lost(..)) { Operand::Int(0) } else { self.operand(block, value) });
                }
                let result = self.intrinsic(block, "SYSCALL", &given, "got");
                self.write(block, Var::Register(V0), Value::Local(result));
                return Ok(());
            }
            "ra_psx_status" => return Ok(()),
            "ra_psx_return" => return Err("it goes back from an exception".to_owned()),
            name if name.starts_with("ra_gte_") => {
                let code = self.address.and_then(self.words).ok_or("a command that is not known")?;
                if code >> 25 != 0x25 {
                    return Err("a command of the geometry coprocessor out of its place".to_owned());
                }
                self.order_of(block, "GTE", &[Operand::Int((code & 0x1ff_ffff).into())]);
                return Ok(());
            }
            name if self.signatures.contains_key(name) => name.to_owned(),
            other => return Err(format!("a call of {other}")),
        };
        let signature = self.signatures.get(&callee).cloned();
        let Value::Stack(sp) = self.read(block, Var::Register(SP)) else { return Err("a stack that is not followed".to_owned()) };
        let variadic = signature.as_ref().is_some_and(|s| s.variadic);
        let known = signature.as_ref().filter(|s| (s.kept.is_none() || s.known) && !s.variadic).map(|s| s.params);
        // A structure given by its value is put where the arguments go, by a loop or a part at a
        // time: all of it is given on, up to the first word that is none of it.
        let whole = variadic && sp + 12 < 0 && (1..4).all(|n| !self.slot(sp + 4 * n));
        let mut passed = Vec::new();
        for n in 0..known.unwrap_or(if whole { 64 } else { 16 }) {
            let value = if n < 4 {
                self.read(block, Var::Register(A0 + n as u8))
            } else {
                let at = sp + 4 * n as i32;
                if at < 0 && !self.slot(at) {
                    if known.is_none() && !whole {
                        break;
                    }
                    let ptr = self.frame_address(block, at, false);
                    let load = Inst::Load { ty: Type::I32, ptr, align: 1, volatile: false };
                    Value::Local(self.emit(block, load, "arg").expect("a load is a value"))
                } else {
                    self.read(block, Var::Slot(at))
                }
            };
            let nothing = match value {
                Value::Lost(..) => true,
                Value::Entry(Var::Register(r)) => !(A0..A0 + 4).contains(&r),
                Value::Entry(Var::Slot(at)) => at < 16 || known.is_none(),
                _ => false,
            };
            if nothing && known.is_none() && n >= 4 {
                break;
            }
            passed.push((!nothing).then_some(value));
        }
        if known.is_none() {
            while passed.last().is_some_and(Option::is_none) {
                passed.pop();
            }
        }
        let mut arguments = Vec::new();
        for value in passed {
            let operand = value.map_or(Operand::Int(0), |value| self.given(block, value));
            arguments.push((Type::I32, operand));
        }
        let ret = if signature.as_ref().is_none_or(|s| s.returns || s.kept.is_some() && !s.known) { Type::I32 } else { Type::Void };
        let mut fn_ty = FnType::new(ret.clone(), arguments.iter().map(|_| Type::I32).collect());
        if variadic {
            fn_ty.params.truncate(signature.as_ref().map_or(0, |s| s.params));
            fn_ty.varargs = true;
        }
        let callee = match target {
            Some(at) => Callee::Indirect(self.memory(block, at)),
            None => Callee::Direct(callee),
        };
        let number = match &callee {
            Callee::Direct(name) => self.names.iter().position(|n| n == name).map_or(u32::MAX, |n| n as u32),
            Callee::Indirect(_) => u32::MAX,
        };
        let result = self.emit(block, Inst::Call { fn_ty, callee, args: arguments, tail: false }, "got");
        for r in (1..=15).chain([24, 25, 32, 33, RA]) {
            self.write(block, Var::Register(r), Value::Lost(r, number));
        }
        if let Some(result) = result {
            self.write(block, Var::Register(V0), Value::Local(result));
        }
        Ok(())
    }

    fn go(&mut self) -> Fallible<()> {
        for at in self.order.clone() {
            self.done[at] = true;
            let source = &self.from.blocks[at];
            for i in &source.instrs {
                if i.address.is_some() {
                    self.address = i.address;
                }
                self.instruction(at, i)?;
            }
            let end = match &source.terminator {
                Terminator::Ret(_) => {
                    if self.read(at, Var::Register(SP)) != Value::Stack(0) {
                        return Err(format!("it leaves another stack at {:#x}", self.address.unwrap_or(0)));
                    }
                    for r in (16..=23).chain([30]) {
                        let value = self.read(at, Var::Register(r));
                        if value != Value::Entry(Var::Register(r)) {
                            if !matches!(value, Value::Local(_)) {
                                return Err("it leaves a register its caller keeps".to_owned());
                            }
                            self.left.push(value);
                        }
                    }
                    let value = self.read(at, Var::Register(V0));
                    let argument = matches!(value, Value::Entry(Var::Register(4..=7) | Var::Slot(16..)));
                    let given = argument || !matches!(value, Value::Entry(_) | Value::Lost(..));
                    let value = if given { self.operand(at, value) } else { Operand::Undef };
                    Terminator::Ret(Some((Type::I32, value)))
                }
                // What a compiler puts before each division itself.
                Terminator::CondBr { then, els, .. } if self.checks(*then) || self.checks(*els) => {
                    let (to, not) = if self.checks(*then) { (els, then) } else { (then, els) };
                    if self.facts.dead.insert((at, not.0 as usize)) {
                        self.changed = true;
                    }
                    Terminator::Br(*to)
                }
                Terminator::CondBr { cond, then, els } => match self.value(cond)? {
                    Value::Const(n) => {
                        let (to, not) = if n & 1 != 0 { (then, els) } else { (els, then) };
                        if to != not && self.facts.dead.insert((at, not.0 as usize)) {
                            self.changed = true;
                        }
                        Terminator::Br(*to)
                    }
                    value => Terminator::CondBr { cond: self.operand(at, value), then: *then, els: *els },
                },
                Terminator::Switch { value, default, cases, .. } if self.from.blocks[default.0 as usize].name.starts_with("switch.bad") => {
                    let value = self.value(value)?;
                    if self.facts.dead.insert((at, default.0 as usize)) {
                        self.changed = true;
                    }
                    self.table(at, value, cases)?
                }
                Terminator::Switch { value, default, cases, .. } => {
                    let value = self.value(value)?;
                    Terminator::Switch {
                        ty: Type::I32,
                        value: self.operand(at, value),
                        default: *default,
                        cases: cases.iter().map(|(n, to)| ((*n as i32).into(), *to)).collect(),
                    }
                }
                other => other.clone(),
            };
            self.ends[at] = end;
        }
        Ok(())
    }

    /// Whether a block only says that a division has no result: by zero, or of the lowest number
    /// by minus one.
    fn checks(&self, block: BlockId) -> bool {
        let block = &self.from.blocks[block.0 as usize];
        block.terminator == Terminator::Unreachable
            && block.address.and_then(self.words).is_some_and(|word| word == 0x0007_000d || word == 0x0006_000d)
    }

    /// The choice a jump through a table is, by what the table is indexed with.
    fn table(&mut self, at: usize, value: Value, cases: &[(i128, BlockId)]) -> Fallible<Terminator> {
        let local = |value: Value| if let Value::Local(v) = value { Some(v) } else { None };
        let place = local(value).and_then(|v| self.loaded.get(&v).copied()).and_then(local);
        let (scaled, table) = place.and_then(|v| self.sums.get(&v).copied()).ok_or("a jump table that is not followed")?;
        let (index, by) = local(scaled).and_then(|v| self.products.get(&v).copied()).ok_or("a jump table with no index")?;
        if by != 4 {
            return Err("a jump table of no words".to_owned());
        }
        // The comparison before it says how many there are.
        let mut bound = None;
        let mut before = self.before[at].clone();
        for _ in 0..3 {
            let [one] = before[..] else { break };
            if let Terminator::CondBr { cond: Operand::Local(cond), .. } = &self.ends[one]
                && let Some((ICond::Ult | ICond::Uge, _, Operand::Local(of), Operand::Int(n))) = self.tests.get(cond)
                && *of == index
            {
                bound = Some(*n as u64);
                break;
            }
            before.clone_from(&self.before[one]);
        }
        let blocks: HashMap<u64, BlockId> = cases.iter().map(|&(n, to)| (canonical(n as u64), to)).collect();
        let mut entries: Vec<BlockId> = Vec::new();
        for n in 0..bound.unwrap_or(256) {
            let word = (self.words)(u64::from(table.cast_unsigned()) + 4 * n);
            match word.and_then(|word| blocks.get(&canonical(word.into()))) {
                Some(&to) => entries.push(to),
                None if bound.is_none() => break,
                None => return Err("a jump table to where no code was found".to_owned()),
            }
        }
        let mut often: BTreeMap<u32, usize> = BTreeMap::new();
        for to in &entries {
            *often.entry(to.0).or_default() += 1;
        }
        let default = often.iter().max_by_key(|&(to, n)| (*n, *to)).map(|(&to, _)| BlockId(to)).ok_or("an empty jump table")?;
        // The table is not read any more.
        self.code[at].retain(|i| i.result != local(value));
        // Nor is a register that still has a word of it anything to read.
        for held in self.held[at].values_mut().filter(|held| **held == value) {
            *held = Value::Lost(V0, u32::MAX);
        }
        let cases = entries.iter().enumerate().filter(|&(_, to)| *to != default).map(|(n, &to)| (n as i128, to)).collect();
        Ok(Terminator::Switch { ty: Type::I32, value: Operand::Local(index), default, cases })
    }

    /// Gives every phi its values, and each that is only one value that value.
    fn join(&mut self) -> Fallible<HashMap<ValueId, Value>> {
        let mut incoming: Vec<Vec<(Value, usize)>> = Vec::new();
        while self.filled < self.phis.len() {
            let (block, var, _) = self.phis[self.filled];
            self.filled += 1;
            let before: Vec<usize> = self.before[block].iter().copied().filter(|&b| !self.facts.dead.contains(&(b, block))).collect();
            let values = before.iter().map(|&b| (self.read(b, var), b)).collect();
            incoming.push(values);
        }
        let mut same: HashMap<ValueId, Value> = HashMap::new();
        let resolve = |same: &HashMap<ValueId, Value>, mut value: Value| {
            while let Value::Local(v) = value
                && let Some(&next) = same.get(&v)
            {
                value = next;
            }
            value
        };
        loop {
            let mut more = false;
            for (n, &(block, var, phi)) in self.phis.iter().enumerate() {
                if same.contains_key(&phi) {
                    continue;
                }
                let mut only = None;
                let mut one = true;
                for &(value, _) in &incoming[n] {
                    let value = resolve(&same, value);
                    if value == Value::Local(phi) {
                        continue;
                    }
                    if only.is_some_and(|other| other != value) {
                        one = false;
                    }
                    only = Some(value);
                }
                if let (true, Some(value)) = (one, only) {
                    same.insert(phi, value);
                    more = true;
                    if !matches!(value, Value::Local(_)) && self.facts.at.insert((block, var), value) != Some(value) {
                        self.changed = true;
                    }
                }
            }
            if !more {
                break;
            }
        }
        if self.changed {
            return Ok(same);
        }
        for block in self.stacks.clone() {
            let held = self.entered.get(&(block, Var::Register(SP))).copied();
            for from in self.before[block].clone() {
                if !self.facts.dead.contains(&(from, block)) && Some(self.read(from, Var::Register(SP))) != held {
                    return Err("a stack that differs between its paths".to_owned());
                }
            }
        }
        if self.left.iter().any(|&value| !matches!(resolve(&same, value), Value::Entry(_))) {
            return Err("it leaves a register its caller keeps".to_owned());
        }
        for (n, (block, _, phi)) in self.phis.clone().into_iter().enumerate() {
            if same.contains_key(&phi) {
                continue;
            }
            let mut values = Vec::new();
            for &(value, from) in &incoming[n] {
                let operand = match resolve(&same, value) {
                    Value::Entry(var) if !matches!(var, Var::Register(4..=7)) && !matches!(var, Var::Slot(at) if at >= 16) => {
                        Operand::Undef
                    }
                    Value::Lost(..) => Operand::Undef,
                    value => self.operand(from, value),
                };
                values.push((operand, BlockId(from as u32)));
            }
            let inst = Inst::Phi { ty: Type::I32, incoming: values };
            self.code[block].insert(0, Instruction { result: Some(phi), inst, address: None });
        }
        Ok(same)
    }
}

/// Goes through `from` once more with what is known, and gives the function when there is nothing
/// new to know.
fn once(
    from: &Function,
    names: &[String],
    signatures: &HashMap<String, Signature>,
    words: Words,
    gp: Option<u32>,
    facts: &mut Facts,
) -> Fallible<Option<Real>> {
    let count = from.blocks.len();
    let mut order = Vec::new();
    // Each block after one that leads to it: the reverse of the order they are left in.
    let mut seen = vec![false; count];
    let mut stack = vec![(0usize, 0usize)];
    seen[0] = true;
    while let Some((at, next)) = stack.pop() {
        let successors = from.blocks[at].terminator.successors();
        if let Some(to) = successors.iter().skip(next).position(|to| !seen[to.0 as usize] && !facts.dead.contains(&(at, to.0 as usize))) {
            let to_index = next + to;
            stack.push((at, to_index + 1));
            let to = successors[to_index].0 as usize;
            seen[to] = true;
            stack.push((to, 0));
        } else {
            order.push(at);
        }
    }
    order.reverse();
    let mut before = vec![Vec::new(); count];
    for &at in &order {
        for to in from.blocks[at].terminator.successors() {
            if !before[to.0 as usize].contains(&at) {
                before[to.0 as usize].push(at);
            }
        }
    }
    if !before[0].is_empty() {
        return Err("its first block is in a loop".to_owned());
    }
    let mut out = Function {
        name: from.name.clone(),
        ty: FnType::new(Type::I32, vec![]),
        params: vec![],
        blocks: vec![],
        linkage: ra_asm_ir::Linkage::External,
        conv: from.conv,
        attrs: vec![],
        address: from.address,
        value_names: vec![],
        value_types: vec![],
        name_index: ra_asm_ir::module::NameIndex::default(),
    };
    let frame = out.new_value("frame", Type::Ptr);
    let args = out.new_value("args", Type::Ptr);
    let dead = facts.dead.len();
    let memory = facts.frame();
    let mut held = vec![HashMap::new(); count];
    held[0].insert(Var::Register(SP), Value::Stack(0));
    held[0].insert(Var::Register(0), Value::Const(0));
    if let Some(gp) = gp {
        held[0].insert(Var::Register(28), Value::Const(gp.cast_signed()));
    }
    let mut b = Builder {
        from,
        names,
        signatures,
        words,
        facts,
        changed: false,
        loaded: HashMap::new(),
        sums: HashMap::new(),
        args,
        more: None,
        gives: false,
        out,
        order,
        before,
        held,
        entered: HashMap::new(),
        phis: vec![],
        filled: 0,
        stacks: vec![],
        done: vec![false; count],
        left: vec![],
        values: HashMap::new(),
        unsigned: HashSet::new(),
        wide: HashSet::new(),
        pointers: HashMap::new(),
        entries: BTreeMap::new(),
        truths: HashMap::new(),
        tests: HashMap::new(),
        products: HashMap::new(),
        bad: HashMap::new(),
        frame,
        code: vec![Vec::new(); count],
        ends: vec![Terminator::Unreachable; count],
        address: None,
    };
    let gone = b.go().and_then(|()| b.join());
    // What was found out while a word of the frame passed for a variable may rest on that.
    if b.facts.frame() != memory {
        b.facts.at.clear();
        b.facts.dead.clear();
        return Ok(None);
    }
    // A function that takes the address of an argument and has put all the registers' from there
    // on beside each other goes through them.
    if let Some(first @ (4 | 8)) = b.facts.arguments
        && b.facts.variadic.is_none()
        && (first..16).step_by(4).all(|at| b.facts.homed.contains(&at))
    {
        b.facts.variadic = Some(first);
        return Ok(None);
    }
    // What goes wrong on a way that is never gone does not count.
    if b.facts.dead.len() > dead {
        return Ok(None);
    }
    let same = gone?;
    if b.changed {
        return Ok(None);
    }
    // The arguments on the stack that are memory are so from the start.
    let mut first = Vec::new();
    if b.facts.variadic.is_none() {
        for at in (16..b.facts.highest).step_by(4) {
            let start = b.code[0].len();
            let value = b.operand(0, Value::Entry(Var::Slot(at)));
            let ptr = b.frame_address(0, at, false);
            b.emit(0, Inst::Store { ty: Type::I32, value, ptr, align: 4, volatile: false }, "");
            first.extend(b.code[0].split_off(start));
        }
    }
    let variadic = b.facts.variadic;
    if let (Some(more), Some(from)) = (b.more, variadic) {
        let last = b.operand(0, Value::Entry(Var::Register(A0 + (from / 4) as u8 - 1)));
        let fn_ty = FnType::new(Type::I32, vec![Type::I32]);
        let inst = Inst::Call { fn_ty, callee: Callee::Direct("MORE".to_owned()), args: vec![(Type::I32, last)], tail: false };
        first.insert(0, Instruction { result: Some(more), inst, address: None });
    }
    b.code[0].splice(0..0, first);
    let mut map = HashMap::new();
    for (&phi, &value) in &same {
        let operand = b.operand(0, value);
        map.insert(phi, operand);
    }
    let Builder { mut out, order, mut code, mut ends, entries, bad, .. } = b;
    let returns = order.iter().any(|&at| matches!(&ends[at], Terminator::Ret(Some((_, v))) if *v != Operand::Undef));
    for &at in &order {
        if let Terminator::Ret(value) = &mut ends[at] {
            if !returns {
                *value = None;
            } else if let Some((_, value @ Operand::Undef)) = value {
                *value = Operand::Int(0);
            }
        }
    }
    for &at in &order {
        out.blocks.push(Block {
            id: BlockId(at as u32),
            name: from.blocks[at].name.clone(),
            instrs: std::mem::take(&mut code[at]),
            terminator: ends[at].clone(),
            address: from.blocks[at].address,
        });
    }
    out.replace_uses(&map);
    clean(&mut out);
    // What reads a register of the system for its caller to find it in another than the result's.
    let read: HashSet<ValueId> = out
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter().flat_map(|i| i.inst.uses()).chain(b.terminator.operands().into_iter().filter_map(Operand::local)))
        .collect();
    let asks = |i: &Instruction| matches!(&i.inst, Inst::Call { callee: Callee::Direct(name), .. } if name == "MFC0");
    if out.blocks.iter().flat_map(|b| &b.instrs).any(|i| asks(i) && i.result.is_some_and(|v| !read.contains(&v))) {
        return Err("it leaves the system's registers in its own".to_owned());
    }
    // What is left of values without a meaning.
    for block in &mut out.blocks {
        for i in &mut block.instrs {
            let phi = matches!(i.inst, Inst::Phi { .. });
            for operand in i.inst.operands_mut() {
                if let Operand::Local(v) = operand
                    && let Some(value) = bad.get(v)
                {
                    if *value == Value::Entry(Var::Register(28)) {
                        *operand = Operand::Global("ra_gp".to_owned());
                    } else if phi {
                        *operand = Operand::Undef;
                    } else if matches!(value, Value::Entry(Var::Slot(_))) {
                        // A word nothing wrote: the function does not mind what it is.
                        *operand = Operand::Int(0);
                    } else {
                        return Err(lost(*value));
                    }
                }
            }
        }
        for operand in block.terminator.operands_mut() {
            if let Operand::Local(v) = operand
                && let Some(value) = bad.get(v)
            {
                return Err(lost(*value));
            }
        }
    }
    let used: HashSet<ValueId> = out
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter().flat_map(|i| i.inst.uses()).chain(b.terminator.operands().into_iter().filter_map(Operand::local)))
        .collect();
    if used.contains(&frame) {
        let size = (-facts.lowest - facts.saved()).max(4).cast_unsigned().next_multiple_of(4);
        let alloca = Inst::Alloca { ty: Type::array(u64::from(size), Type::I8), align: 4 };
        out.blocks[0].instrs.insert(0, Instruction { result: Some(frame), inst: alloca, address: None });
    }
    if used.contains(&args) {
        let alloca = Inst::Alloca { ty: Type::array(facts.highest.cast_unsigned().into(), Type::I8), align: 4 };
        out.blocks[0].instrs.insert(0, Instruction { result: Some(args), inst: alloca, address: None });
    }
    let place = |var: &Var| match var {
        Var::Register(r) => usize::from(r - A0),
        Var::Slot(at) => (at / 4) as usize,
    };
    let given: BTreeMap<usize, ValueId> = entries
        .iter()
        .filter(|(var, v)| used.contains(v) && (matches!(var, Var::Register(4..=7)) || matches!(var, Var::Slot(16..))))
        .map(|(var, &v)| (place(var), v))
        .collect();
    let params = match variadic {
        Some(first) => (first / 4) as usize,
        None => given.keys().last().map_or(0, |n| n + 1),
    };
    if params > 48 {
        return Err("arguments without end".to_owned());
    }
    for n in 0..params {
        let v = given.get(&n).copied().unwrap_or_else(|| out.new_value("unused", Type::I32));
        out.params.push(v);
    }
    out.ty = FnType::new(if returns { Type::I32 } else { Type::Void }, vec![Type::I32; params]);
    out.ty.varargs = variadic.is_some();
    // The first block is the entry's whatever its number is; the numbers go up from it.
    Ok(Some(Real { function: out, params, returns, variadic: variadic.is_some() }))
}

/// The segment a jump reaches: the kernel's code runs at the bottom of memory and at its mirror.
fn segment(at: u64) -> u64 {
    if at < 0x20_0000 { 0x8 } else { at >> 28 }
}

fn opposite(cond: ICond) -> ICond {
    match cond {
        ICond::Eq => ICond::Ne,
        ICond::Ne => ICond::Eq,
        ICond::Ugt => ICond::Ule,
        ICond::Uge => ICond::Ult,
        ICond::Ult => ICond::Uge,
        ICond::Ule => ICond::Ugt,
        ICond::Sgt => ICond::Sle,
        ICond::Sge => ICond::Slt,
        ICond::Slt => ICond::Sge,
        ICond::Sle => ICond::Sgt,
    }
}

fn lost(value: Value) -> String {
    match value {
        Value::Lost(r, callee) => format!("lost:{r}:{callee}"),
        Value::Entry(Var::Register(r)) => format!("it reads {} of its caller", crate::kernel_c::register(r)),
        Value::Entry(Var::Slot(_)) => "it reads a word of its frame nothing wrote".to_owned(),
        _ => "a value without a meaning".to_owned(),
    }
}

/// Drops what nothing reads.
fn clean(function: &mut Function) {
    let mut defined: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
    let mut live: Vec<ValueId> = Vec::new();
    for block in &function.blocks {
        for i in &block.instrs {
            if i.inst.has_side_effects() {
                live.extend(i.inst.uses());
            } else if let Some(result) = i.result {
                defined.insert(result, i.inst.uses());
            }
        }
        live.extend(block.terminator.operands().into_iter().filter_map(Operand::local));
    }
    let mut kept: HashSet<ValueId> = HashSet::new();
    while let Some(v) = live.pop() {
        if kept.insert(v)
            && let Some(uses) = defined.get(&v)
        {
            live.extend(uses);
        }
    }
    for block in &mut function.blocks {
        block.instrs.retain(|i| i.inst.has_side_effects() || i.result.is_some_and(|v| kept.contains(&v)));
    }
}

/// `module` with each of its functions in one piece. The analysis starts a function wherever a
/// jump table or a call that comes back twice goes on, where the table's words are addresses of
/// the other mirror or the call is one of its own: those pieces go back into the function they
/// are of.
fn whole(module: &Module, ours: impl Fn(u64) -> bool, named: impl Fn(u64) -> bool, words: Words) -> Module {
    let mut functions: Vec<Function> = module.functions.iter().filter(|f| f.address.is_some_and(&ours)).cloned().collect();
    let by_name: HashMap<String, usize> = functions.iter().enumerate().map(|(n, f)| (f.name.clone(), n)).collect();
    let by_address: BTreeMap<u64, usize> =
        functions.iter().enumerate().rev().filter_map(|(n, f)| f.address.map(|at| (canonical(at), n))).collect();
    let jumps = |block: &Block| match (block.instrs.last().map(|i| &i.inst), &block.terminator) {
        (Some(Inst::Call { callee: Callee::Direct(name), .. }), Terminator::Ret(_)) => by_name.get(name).copied(),
        _ => None,
    };
    let mut called: HashSet<usize> = (0..functions.len()).filter(|&n| functions[n].address.is_some_and(&named)).collect();
    for block in functions.iter().flat_map(|f| &f.blocks) {
        let calls = block.instrs.iter().filter_map(|i| match &i.inst {
            Inst::Call { callee: Callee::Direct(name), .. } => by_name.get(name).copied(),
            _ => None,
        });
        let calls: Vec<usize> = calls.collect();
        called.extend(&calls[..calls.len() - usize::from(jumps(block).is_some())]);
    }
    let pieces = functions.clone();
    let piece = |of: u64, at: u64| {
        let at = canonical(at);
        let of = canonical(of);
        let n = *by_address.get(&at)?;
        // What follows a return is a function of its own.
        if words(at - 8) == Some(0x03e0_0008) {
            return None;
        }
        let between = by_address.range(of + 1..=at.max(of + 1)).any(|(_, n)| called.contains(n));
        (at > of && !between).then_some(n)
    };
    let mut parts: HashSet<usize> = HashSet::new();
    for (n, f) in functions.iter_mut().enumerate() {
        let Some(start) = f.address else { continue };
        let mut at = 0;
        while at < f.blocks.len() {
            assert!(f.blocks.len() < 20000, "{} grows", f.name);
            if let Some(to) = jumps(&f.blocks[at])
                && to != n
                && let Some(to) = pieces[to].address.and_then(|to| piece(start, to))
            {
                let into = join_in(f, &pieces[to]);
                f.blocks[at].instrs.pop();
                f.blocks[at].terminator = Terminator::Br(into);
                parts.insert(to);
            }
            if let Terminator::Switch { value: Operand::Local(value), cases, .. } = &f.blocks[at].terminator
                && cases.is_empty()
                && let Some(table) = table_of(&f.blocks[at], *value)
            {
                let mut found = Vec::new();
                // The comparison before it says how many there are: the next table follows.
                let count = f.blocks.iter().filter(|b| b.terminator.successors().contains(&BlockId(at as u32))).find_map(|b| {
                    b.instrs.iter().rev().find_map(|i| match i.inst {
                        Inst::ICmp { cond: ICond::Ult, rhs: Operand::Int(n), .. } => Some(n as u64),
                        _ => None,
                    })
                });
                for entry in 0..count.unwrap_or(256) {
                    let Some(word) = words(table + 4 * entry) else { break };
                    let to = canonical(word.into());
                    let into = if let Some(block) =
                        f.blocks.iter().position(|b| b.address.map(canonical) == Some(to) && b.name.starts_with("b_"))
                    {
                        BlockId(block as u32)
                    } else if let Some(to) = piece(start, to) {
                        parts.insert(to);
                        join_in(f, &pieces[to])
                    } else {
                        break;
                    };
                    found.push((i128::from(to), into));
                }
                found.sort_unstable_by_key(|&(n, _)| n);
                found.dedup();
                if let Terminator::Switch { cases, .. } = &mut f.blocks[at].terminator {
                    *cases = found;
                }
            }
            at += 1;
        }
    }
    // One that is a block of another is nobody's function.
    let inner: HashSet<u64> = functions
        .iter()
        .enumerate()
        .filter(|(n, _)| !parts.contains(n))
        .flat_map(|(_, f)| f.blocks.iter().skip(1).filter_map(|b| b.address))
        .map(canonical)
        .collect();
    let mut n = 0;
    functions.retain(|f| {
        n += 1;
        called.contains(&(n - 1))
            || f.address.is_some_and(|at| words(canonical(at) - 8) == Some(0x03e0_0008))
            || !f.address.is_some_and(|at| inner.contains(&canonical(at)))
    });
    Module { functions, triple: module.triple.clone(), data_layout: module.data_layout.clone(), ..Module::default() }
}

/// Where the jump table is whose word `value` is, in the block that jumps by it.
fn table_of(block: &Block, value: ValueId) -> Option<u64> {
    let of = |v: ValueId| block.instrs.iter().find(|i| i.result == Some(v)).map(|i| &i.inst);
    let mut at = value;
    let mut loaded = false;
    loop {
        at = match of(at)? {
            Inst::Cast { value, .. } => value.local()?,
            Inst::Load { ptr, .. } if !loaded => {
                loaded = true;
                ptr.local()?
            }
            Inst::Bin { op: BinOp::Add, rhs: Operand::Int(n), .. } if loaded => return Some(u64::from((*n as i32).cast_unsigned())),
            _ => return None,
        };
    }
}

/// Puts the blocks of `part` into `f`, but for those it has, and gives the first.
fn join_in(f: &mut Function, part: &Function) -> BlockId {
    let have = |f: &Function, at: Option<u64>| {
        let at = canonical(at?);
        f.blocks.iter().position(|b| b.address.map(canonical) == Some(at) && b.name.starts_with("b_")).map(|n| BlockId(n as u32))
    };
    if let Some(block) = have(f, part.address) {
        return block;
    }
    let mut values: HashMap<ValueId, ValueId> = part.params.iter().copied().zip(f.params.iter().copied()).collect();
    let mut blocks: Vec<BlockId> = Vec::new();
    let mut new = Vec::new();
    let mut next = f.blocks.len() as u32;
    for block in &part.blocks {
        if block.name.starts_with("b_")
            && let Some(own) = have(f, block.address)
        {
            blocks.push(own);
            continue;
        }
        blocks.push(BlockId(next));
        next += 1;
        new.push(block);
    }
    for i in new.iter().flat_map(|b| &b.instrs) {
        if let Some(v) = i.result {
            let own = f.new_value(part.value_name(v), part.value_type(v).clone());
            values.insert(v, own);
        }
    }
    let to = |b: &BlockId| blocks[b.0 as usize];
    for block in new {
        let mut block = block.clone();
        block.id = BlockId(f.blocks.len() as u32);
        for i in &mut block.instrs {
            i.result = i.result.map(|v| values[&v]);
            if let Inst::Phi { incoming, .. } = &mut i.inst {
                for (_, from) in incoming {
                    *from = to(from);
                }
            }
        }
        for operand in block.instrs.iter_mut().flat_map(|i| i.inst.operands_mut()).chain(block.terminator.operands_mut()) {
            if let Operand::Local(v) = operand {
                *v = values.get(v).copied().unwrap_or(*v);
            }
        }
        match &mut block.terminator {
            Terminator::Br(b) => *b = to(b),
            Terminator::CondBr { then, els, .. } => (*then, *els) = (to(then), to(els)),
            Terminator::Switch { default, cases, .. } => {
                *default = to(default);
                for (_, b) in cases {
                    *b = to(b);
                }
            }
            Terminator::Ret(_) | Terminator::Unreachable => {}
        }
        f.blocks.push(block);
    }
    blocks[0]
}

impl Signature {
    /// The function is a call of the BIOS by its number, of which the prototype may be known.
    fn calls_bios(&mut self, table: u64, number: u64) {
        if let Some(known) = ra_asm_lift::raise::prototypes::psx_bios(table, number) {
            self.calls = Some(known.name);
            self.known = known.params <= 4;
            self.params = usize::from(known.params);
            self.returns = known.returns;
        }
        self.kept = Some(format!("it calls the BIOS: {table:02X}({number:02X}h)"));
    }
}

/// Whether `f` makes the address of an instruction in its own middle and jumps through a register:
/// into an unrolled loop, as an assembly copy does. The C of it would jump to where the code was.
fn jumps_inside(f: &Function, words: Words) -> bool {
    let ours: BTreeSet<u64> = f.blocks.iter().flat_map(|b| b.instrs.iter().filter_map(|i| i.address).chain(b.address)).collect();
    let (Some(&first), Some(&last)) = (ours.first(), ours.last()) else { return false };
    let code: Vec<u32> = (first..=last + 8).step_by(4).map_while(words).collect();
    // `jr` through any register but `ra` that `addu` or `subu` makes.
    let sum = |register: u32| {
        code.iter().any(|w| w >> 26 == 0 && matches!(w & 0x7ff, 0x21 | 0x23) && w >> 11 & 31 == register && w >> 16 & 31 != 0)
    };
    if !code.iter().any(|w| w & 0xfc1f_ffff == 8 && w >> 21 != 31 && sum(w >> 21)) {
        return false;
    }
    code.iter().enumerate().filter(|(_, w)| *w >> 26 == 15).any(|(n, high)| {
        let register = high >> 16 & 31;
        code[n + 1..].iter().take(4).any(|low| {
            // `addiu` and `ori`.
            let part = match low >> 26 {
                9 => i32::from(*low as u16 as i16) as u32,
                13 => low & 0xffff,
                _ => return false,
            };
            let made = u64::from((high << 16).wrapping_add(part)) & 0x1fff_ffff;
            low >> 21 & 31 == register && made > first & 0x1fff_ffff && made <= last & 0x1fff_ffff
        })
    })
}

/// Whether `f` has a loop with nothing in it that the machine code has not: what is left of a jump
/// to code that was taken for another function.
fn goes_round(f: &Function, words: Words) -> bool {
    f.blocks.iter().any(|b| {
        let own = b.address.is_some_and(|at| {
            (0..4)
                .filter_map(|n| words(at + 4 * n))
                .any(|w| w == 0x1000_ffff || w >> 26 == 2 && u64::from(w & 0x3ff_ffff) << 2 == at & 0xfff_fffc)
        });
        b.instrs.is_empty() && b.terminator == Terminator::Br(b.id) && !own
    })
}

/// The words of `f`'s frame that are read again right after they are written, where the register
/// still has them: what a compiler does for a `volatile` local, as a wait counts with.
fn volatile_locals(f: &Function, words: Words) -> BTreeSet<i32> {
    let ours: BTreeSet<u64> = f.blocks.iter().flat_map(|b| b.instrs.iter().filter_map(|i| i.address)).collect();
    let word = |at: u64| ours.contains(&at).then(|| words(at)).flatten();
    // `addiu sp, sp, -n`.
    let Some(frame) = ours.iter().find_map(|&at| word(at).filter(|w| w >> 16 == 0x27bd && w & 0x8000 != 0)) else { return BTreeSet::new() };
    let frame = i32::from(frame as u16 as i16);
    ours.iter()
        .filter_map(|&at| {
            let store = word(at).filter(|w| w >> 21 == 0xafa0 >> 5)?;
            let again = |at: u64| word(at).is_some_and(|w| w >> 21 == 0x8fa0 >> 5 && (w ^ store) & 0xffff == 0);
            (again(at + 4) || again(at + 8)).then(|| frame + i32::from(store as u16 as i16))
        })
        .filter(|at| *at < 0)
        .collect()
}

/// The table and the number of the BIOS call the code at `at` is all of: `li t2, table`, `jr t2`,
/// `li t1, number`.
fn bios_stub(at: u64, words: Words) -> Option<(u64, u64)> {
    let word = |n: u64| words(at + 4 * n);
    let table = match word(0)? {
        0x240a_00a0 => 0xa0,
        0x240a_00b0 => 0xb0,
        0x240a_00c0 => 0xc0,
        _ => return None,
    };
    let number = word(2).filter(|w| w >> 16 == 0x2409)?;
    (word(1)? == 0x0140_0008).then_some((table, u64::from(number & 0xffff)))
}

/// Whether the code at `at` is a module's place for a function of another, which the loader has
/// jump there: `jr ra`, `li zero, number`.
fn imports(at: u64, words: Words) -> bool {
    words(at) == Some(0x03e0_0008) && words(at + 4).is_some_and(|word| word >> 16 == 0x2400)
}

/// The functions `module` has at the addresses `ours`, each as a function of C or with why it is
/// kept as it is. `twice` are those a call of which comes back twice; `gp` is what the program's
/// start gives that register for good, when it does.
pub(crate) fn functions(
    module: &Module,
    ours: impl Fn(u64) -> bool,
    twice: &HashSet<u64>,
    words: Words,
    gp: Option<u32>,
) -> (Vec<Real>, HashMap<String, Signature>) {
    let ours: Vec<&Function> = module.functions.iter().filter(|f| f.address.is_some_and(&ours)).collect();
    let names: Vec<String> = ours.iter().map(|f| f.name.clone()).collect();
    let mut signatures: HashMap<String, Signature> = ours
        .iter()
        .map(|f| {
            let kept = f.address.is_some_and(|at| twice.contains(&at)).then(|| "setjmp".to_owned());
            (f.name.clone(), Signature { kept, ..Signature::default() })
        })
        .collect();
    for f in &ours {
        if let Some((table, number)) = f.address.and_then(|at| bios_stub(at, words)) {
            signatures.get_mut(&f.name).expect("every function has a signature").calls_bios(table, number);
        } else if f.address.is_some_and(|at| imports(at, words)) {
            // What it calls is another module's, which may give something.
            signatures.get_mut(&f.name).expect("every function has a signature").kept = Some("it calls another module".to_owned());
        }
    }
    for f in &ours {
        let entry = signatures.get_mut(&f.name).expect("every function has a signature");
        if entry.kept.is_none() && jumps_inside(f, words) {
            entry.kept = Some("it computes a jump into itself".to_owned());
        }
    }
    let mut made: Vec<Real> = Vec::new();
    for _ in 0..80 {
        // A result that is missing may be found a round later: it counts once nothing else moves.
        let mut waits: Vec<(String, Option<String>)> = Vec::new();
        let mut next = signatures.clone();
        made.clear();
        for f in &ours {
            if signatures[&f.name].kept.is_some() {
                continue;
            }
            let mut facts = Facts { memory: volatile_locals(f, words), ..Facts::default() };
            let mut result = Err("it never settles".to_owned());
            for _ in 0..200 {
                match once(f, &names, &signatures, words, gp, &mut facts) {
                    Ok(None) => {}
                    Ok(Some(real)) => {
                        result =
                            if goes_round(&real.function, words) { Err("it goes on in another function".to_owned()) } else { Ok(real) };
                        break;
                    }
                    Err(why) => {
                        result = Err(why);
                        break;
                    }
                }
            }
            let entry = next.get_mut(&f.name).expect("every function has a signature");
            match result {
                Ok(real) => {
                    entry.params = entry.params.max(real.params);
                    entry.returns |= real.returns;
                    entry.variadic |= real.variadic;
                    made.push(real);
                }
                Err(why) => {
                    // A second result: the function that gives it stays as it is too.
                    if let Some(call) = why.strip_prefix("bios:") {
                        let mut parts = call.split(':').map(|n| n.parse::<u64>().unwrap_or(0));
                        let (table, number) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
                        entry.calls_bios(table, number);
                    } else if let Some(callee) = why.strip_prefix("lost:2:") {
                        waits.push((f.name.clone(), callee.parse::<usize>().ok().and_then(|n| names.get(n)).cloned()));
                    } else if let Some(rest) = why.strip_prefix("lost:") {
                        let mut parts = rest.split(':').map(|n| n.parse::<usize>().unwrap_or(usize::MAX));
                        let (register, callee) = (parts.next(), parts.next());
                        entry.kept = Some(format!("it reads {} after a call", crate::kernel_c::register(register.unwrap_or(0) as u8)));
                        if let Some(callee) = callee.and_then(|n| names.get(n))
                            && let Some(other) = next.get_mut(callee)
                            && other.kept.is_none()
                            && register != Some(usize::from(V0))
                        {
                            let more = if register == Some(usize::from(V1)) { "it gives v1 too" } else { "it gives more than v0" };
                            other.kept = Some(more.to_owned());
                        }
                    } else {
                        entry.kept = Some(why);
                    }
                }
            }
        }
        if next == signatures {
            // Functions that call each other, or themselves, wait for one another's result: they
            // give one, as what reads it was compiled from a call that has it.
            let waiting: HashSet<&String> = waits.iter().map(|(name, _)| name).collect();
            let mut circle = false;
            for callee in waits.iter().filter_map(|(_, callee)| callee.as_ref()).filter(|callee| waiting.contains(callee)) {
                let entry = next.get_mut(callee).expect("every function has a signature");
                circle |= !std::mem::replace(&mut entry.returns, true);
            }
            if !circle {
                for (name, _) in &waits {
                    next.get_mut(name).expect("every function has a signature").kept = Some("it reads v0 after a call".to_owned());
                }
            }
        }
        let settled = next == signatures;
        signatures = next;
        if settled {
            break;
        }
    }
    made.retain(|real| signatures[&real.function.name].kept.is_none());
    // A parameter only another function's later round asked for.
    for real in &mut made {
        let signature = &signatures[&real.function.name];
        while !signature.variadic && real.function.params.len() < signature.params {
            let v = real.function.new_value("unused", Type::I32);
            real.function.params.push(v);
            real.function.ty = FnType::new(real.function.ty.ret.clone(), vec![Type::I32; real.function.params.len()]);
        }
    }
    (made, signatures)
}

/// What the sources are written with.
pub(crate) const HEADER: &str = include_str!("real.h");

/// Writes the C of `image`, a BIOS or a program a console loads, into `out`: ordinary functions
/// for the console's own compiler. `entries` are functions a run found that nothing names.
pub(crate) fn decompile(image: &ra_asm_pe::Image, out: &std::path::Path, entries: &[u64]) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let bios = if image.psx.is_some() { crate::kernel_c::Bios::of_program(image) } else { crate::kernel_c::Bios::of(image)? };
    let options = ra_asm_lift::LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
    let mut whole = ra_asm_lift::Whole::lift_rom_with(image, entries, &[], options, ra_asm_lift::RaiseLevel::Machine)?;
    crate::kernel_c::plain(&mut whole.lifted.module, |at| bios.source(at).is_some());
    std::fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    // The program itself, which a disc has among its files: the C is put back into a copy of it.
    if image.psx.is_some() {
        std::fs::write(out.join("program.exe"), image.file()).with_context(|| format!("cannot write into {}", out.display()))?;
    }
    for (name, text) in sources(&whole.lifted.module, &bios) {
        let path = out.join(name);
        std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// The files of the C of `module`'s BIOS or program: the header, a source for each program, and the list of
/// every function with its place, its size and why it is kept if it is.
pub(crate) fn sources(module: &Module, bios: &crate::kernel_c::Bios) -> Vec<(String, String)> {
    // Past its own code the ROM has what it copies to RAM, which is known by where it runs.
    let source = |at: u64| bios.source(at).filter(|_| !(0x1fc1_0000..0x1fc8_0000).contains(&(at & 0x1fff_ffff)));
    let twice: HashSet<u64> = module.functions.iter().filter_map(|f| f.address).filter(|&at| bios.name(at) == Some("setjmp")).collect();
    let words = |at: u64| bios.word(at);
    let module = &whole(module, |at| source(at).is_some(), |at| bios.name(at).is_some(), &words);
    let (made, signatures) = functions(module, |at| source(at).is_some(), &twice, &words, bios.gp());
    // Where each function's code is: from its first instruction, as far as it goes on without
    // another's between.
    let mut places: BTreeMap<u64, (String, u64)> = BTreeMap::new();
    let mut starts: BTreeSet<u64> = BTreeSet::new();
    let ours: Vec<(&Function, u64)> =
        module.functions.iter().filter_map(|f| f.address.filter(|&at| source(at).is_some()).map(|at| (f, canonical(at)))).collect();
    starts.extend(ours.iter().map(|&(_, at)| at));
    // The instructions more than one function goes through are not one's own to replace.
    let mut users: HashMap<u64, u32> = HashMap::new();
    let mut counted = HashSet::new();
    for (f, at) in &ours {
        // One function reached through both mirrors is one.
        if !counted.insert(at) {
            continue;
        }
        let all: BTreeSet<u64> = f.blocks.iter().flat_map(|b| b.instrs.iter().filter_map(|i| i.address)).map(canonical).collect();
        for a in all {
            *users.entry(a).or_default() += 1;
        }
    }
    for (f, at) in &ours {
        let own: BTreeSet<u64> = f
            .blocks
            .iter()
            .flat_map(|b| b.instrs.iter().filter_map(|i| i.address).chain(b.address))
            .map(canonical)
            .filter(|a| a >= at)
            .collect();
        let next = starts.range(at + 1..).next().copied().unwrap_or(u64::MAX);
        let mut end = *at;
        for a in own {
            if a >= next || a > end + 16 || users.get(&a).is_some_and(|&n| n > 1) {
                break;
            }
            end = a;
        }
        places.entry(*at).or_insert((f.name.clone(), (end + 4).min(next) - at));
    }
    // A name for each: the BIOS's own, that of the function a stub calls, or its address.
    let mut names: BTreeMap<u64, String> = BTreeMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    for (&at, (name, _)) in &places {
        let part = source(at).filter(|_| bios.header() == "bios.h").map_or("bios", |part| part.trim_end_matches(".c"));
        let wanted = match (bios.name(at), signatures[name].calls) {
            (Some(name), _) => name.to_owned(),
            (None, Some(call)) => format!("{part}_{call}"),
            _ => format!("F_{at:08x}"),
        };
        let name = if taken.insert(wanted.clone()) { wanted } else { format!("{wanted}_{at:08x}") };
        taken.insert(name.clone());
        names.insert(at, name);
    }
    let renamed: HashMap<&str, &str> = ours.iter().map(|(f, at)| (f.name.as_str(), names[at].as_str())).collect();
    let unit = Module {
        functions: made
            .into_iter()
            .map(|real| real.function)
            .filter(|f| f.address.is_some_and(|at| places[&canonical(at)].0 == f.name))
            .collect(),
        triple: module.triple.clone(),
        data_layout: module.data_layout.clone(),
        ..Module::default()
    };
    let c = ra_asm_emit::emit_unit(&unit, &ra_asm_emit::COptions::default());
    let mut parts: BTreeMap<&str, String> = BTreeMap::new();
    let mut prototypes = String::new();
    let mut texts: BTreeMap<u64, (&str, String)> = BTreeMap::new();
    for (f, text) in unit.functions.iter().zip(&c.functions) {
        let at = canonical(f.address.expect("each has an address"));
        let mut text = readable(&text.text, &renamed);
        if signatures[&f.name].variadic
            && let Some(end) = text.find(") {")
        {
            text.insert_str(end, ", ...");
        }
        texts.insert(at, (source(at).expect("each has a source"), waits(&text)));
    }
    for (&at, (name, _)) in &places {
        let signature = &signatures[name];
        let ret = if signature.returns || signature.kept.is_some() && !signature.known { "u32" } else { "void" };
        let mut params = match (signature.kept.is_some() && !signature.known, signature.params) {
            (true, _) => String::new(),
            (_, 0) => "void".to_owned(),
            (_, n) => vec!["u32"; n].join(", "),
        };
        if signature.variadic {
            params.push_str(", ...");
        }
        let twice = signature.calls == Some("setjmp") || signature.kept.as_deref() == Some("setjmp");
        let twice = if twice { " __attribute__((returns_twice))" } else { "" };
        prototypes.push_str(&format!("{ret} {}({params}){twice};\n", names[&at]));
        if let Some((part, text)) = texts.get(&at) {
            let file = parts.entry(part).or_insert_with(|| format!("#include \"{}\"\n", bios.header()));
            file.push_str(&format!("\n/* {at:#010x} */\n{}\n", text.trim_end()));
        }
    }
    let mut list = String::new();
    for (at, (name, size)) in &places {
        let kept = signatures[name].kept.as_deref().map(|why| format!(" {why}")).unwrap_or_default();
        let signature = &signatures[name];
        let params = if signature.kept.is_none() || signature.known { signature.params.to_string() } else { "?".to_owned() };
        let returns = u8::from(signature.returns || signature.kept.is_some() && !signature.known);
        list.push_str(&format!("{at:#010x} {size} {} {params} {returns}{kept}\n", names[at]));
    }
    let mut out =
        vec![(bios.header().to_owned(), HEADER.replace("/* prototypes */", prototypes.trim_end())), ("functions.txt".to_owned(), list)];
    out.extend(parts.into_iter().map(|(name, text)| (name.to_owned(), text)));
    out
}

/// The address with the mirror the kernel's functions are named by.
fn canonical(at: u64) -> u64 {
    if at < 0x20_0000 { at | 0x8000_0000 } else { at }
}

/// The loops that only wait say so. One that does nothing but take its time is taken out by a
/// compiler otherwise; one that looks at the same place until it changes most often counts its
/// looks to give up, which it does too early where a look takes less than the console's own.
fn waits(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n];
        out.push(line.to_owned());
        n += 1;
        let start = line.trim_start();
        let indent = line.len() - start.len();
        let loops = line.ends_with('{') && (start.starts_with("do {") || start.starts_with("while (") || start.starts_with("for ("));
        if !loops {
            continue;
        }
        let ends = |l: &&str| l.len() - l.trim_start().len() == indent && l.trim_start().starts_with('}');
        let Some(len) = lines[n..].iter().position(|l| ends(&l)) else { continue };
        let body = &lines[n - 1..=n + len];
        let forever = start.starts_with("for (;;)");
        // What it does on its way out it does once.
        let leaves = |l: &str| l.trim_start().starts_with("return");
        if !body.iter().any(|l| l.contains("volatile") || calls(l) && !leaves(l) || stores(l))
            && (polls(body) || !forever && !body.iter().any(|l| loads(l)))
        {
            out.push(format!("{}WAIT();", " ".repeat(indent + 4)));
        }
    }
    out.join("\n")
}

/// Whether a line of C reads memory or a device.
fn loads(line: &str) -> bool {
    ["U8(", "U16(", "U32("].iter().any(|access| line.contains(access))
}

/// Whether a line of C writes memory or a device.
fn stores(line: &str) -> bool {
    let line = line.trim_start();
    ["U8(", "U16(", "U32("].iter().any(|access| line.starts_with(access)) && line.contains(") = ")
}

/// Whether a loop reads, and always the same places: no name in an address is counted on in it.
fn polls(body: &[&str]) -> bool {
    let mut names = HashSet::new();
    for line in body {
        for access in ["U8(", "U16(", "U32("] {
            for (at, _) in line.match_indices(access) {
                let address = &line[at + access.len()..];
                let address = &address[..address.find(')').unwrap_or(address.len())];
                names.extend(
                    address
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .filter(|w| w.starts_with(|c: char| c.is_ascii_lowercase())),
                );
            }
        }
    }
    let moves = |line: &&str, name: &str| {
        line.match_indices(name).any(|(at, _)| {
            let before = line[..at].chars().next_back();
            let after = &line[at + name.len()..];
            before.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
                && (after.starts_with("++")
                    || after.starts_with("--")
                    || after.starts_with(" += ")
                    || after.starts_with(" -= ")
                    || after.starts_with(" = ") && !loads(after))
        })
    };
    body.iter().any(|l| loads(l)) && !names.iter().any(|name| body.iter().any(|l| moves(l, name)))
}

/// Whether a line of C calls something: a name before a parenthesis that is no word of C's, or a
/// call through a pointer.
fn calls(line: &str) -> bool {
    line.contains("))(")
        || line.match_indices('(').any(|(at, _)| {
            let word = line[..at].rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("");
            !word.is_empty() && !matches!(word, "if" | "for" | "while" | "switch" | "return" | "U8" | "U16" | "U32")
        })
}

/// The text of a function in the header's words, its calls by the functions' names.
fn readable(text: &str, names: &HashMap<&str, &str>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars().chain(['\n']) {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        out.push_str(match word.as_str() {
            "uint32_t" => "u32",
            "uint16_t" => "u16",
            "uint8_t" => "u8",
            "uint64_t" => "u64",
            "int32_t" => "s32",
            "int16_t" => "s16",
            "int8_t" => "s8",
            "int64_t" => "s64",
            "RA_U32" => "U32",
            "RA_U16" => "U16",
            "RA_U8" => "U8",
            other => names.get(other).copied().unwrap_or(other),
        });
        word.clear();
        out.push(c);
    }
    // The entry's mark is the host's.
    let start = out.find(" RA_ENTER(").zip(out.find(");"));
    if let Some((start, end)) = start {
        out.replace_range(start..end + 2, "");
    }
    out
}
