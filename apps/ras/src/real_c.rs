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
    BinOp, Block, BlockId, Callee, Cast, FCond, FnType, Function, ICond, Inst, Instruction, Module, Operand, Terminator, Type, ValueId,
};

const SP: u8 = 29;
const HI: u8 = 32;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const RA: u8 = 31;
/// The registers of the Allegrex's FPU, after the general ones, and its condition.
const F0: u8 = 40;
const F12: u8 = F0 + 12;
const FCC: u8 = F0 + 32;
/// How many of them take arguments, from `f12` on.
const FLOATS: usize = 8;
/// What marks the number of a call through a pointer, by its address.
const POINTER: u32 = 0x8000_0000;

/// Whether a register has a single rather than a word.
fn single(register: u8) -> bool {
    (F0..FCC).contains(&register)
}

fn register_name(register: u8) -> std::borrow::Cow<'static, str> {
    match register {
        FCC => "fcc".into(),
        n if single(n) => format!("f{}", n - F0).into(),
        n => crate::kernel_c::register(n).into(),
    }
}

/// How a console's compilers pass arguments: how many registers from `a0` on take them, and the room
/// a caller leaves on the stack before those that come after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Abi {
    registers: u8,
    home: i32,
    /// How wide a place on the stack is: a register's own width. Where that is eight bytes a word
    /// is in the four of them the processor has last.
    word: i32,
    /// The processor is the Allegrex, whose own instructions the header has words for.
    allegrex: bool,
}

/// The `PlayStation`'s, where the room is as large as what the registers take.
pub(crate) const O32: Abi = Abi { registers: 4, home: 16, word: 4, allegrex: false };
/// The `PlayStation Portable`'s. A function that takes any number of arguments puts those of the
/// registers right below the stack's itself.
pub(crate) const EABI: Abi = Abi { registers: 8, home: 0, word: 4, allegrex: true };
/// The Nintendo 64's, as its open compiler has it: the `PlayStation`'s with registers of 64 bits.
pub(crate) const O64: Abi = Abi { registers: 4, home: 32, word: 8, allegrex: false };

impl Abi {
    /// Whether what a variable holds at a function's entry is an argument.
    fn argument(self, var: Var) -> bool {
        match var {
            Var::Register(r) if single(r) => self.allegrex && (F12..F12 + FLOATS as u8).contains(&r),
            Var::Register(r) => (A0..A0 + self.registers).contains(&r),
            Var::Slot(at) => at >= self.home,
        }
    }

    /// Which argument a variable is.
    fn number(self, var: Var) -> usize {
        match var {
            Var::Register(r) => usize::from(r - A0),
            Var::Slot(at) => usize::from(self.registers) + ((at - self.home) / self.word) as usize,
        }
    }

    /// Where the first register's argument is when all are beside each other, from the stack
    /// pointer of the entry.
    fn first(self) -> i32 {
        self.home - self.word * i32::from(self.registers)
    }

    fn place(self, register: u8) -> i32 {
        self.first() + self.word * i32::from(register - A0) + self.low()
    }

    /// Where in a place on the stack its word is.
    fn low(self) -> i32 {
        self.word - 4
    }

    /// The registers have 64 bits.
    fn wide(self) -> bool {
        self.word == 8
    }
}

/// Whether a function gives the register back as it found it.
fn saved(register: u8) -> bool {
    matches!(register, 16..=23 | 28 | 30 | 31 | 60..=71)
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
    /// The singles it takes, which have registers of their own.
    pub floats: usize,
    pub returns: bool,
    /// What it gives is 64 bits, or a single: a caller reads those registers after it.
    pub long: bool,
    pub float: bool,
    /// Where it is.
    pub at: u64,
    /// Others may call it that are not seen here.
    pub exported: bool,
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
    /// The lowest the stack pointer is.
    deepest: i32,
    /// It gives `gp` to what it calls: what the register has is asked for wherever it is read.
    global: bool,
    /// The functions it calls, whose signatures it goes by.
    asked: HashSet<String>,
    /// The calls through a pointer after which another register than `v0` is read, and which.
    results: HashSet<(u32, u8)>,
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
    pub floats: usize,
    pub returns: bool,
    pub long: bool,
    pub variadic: bool,
}

/// What the ROM has at an address.
type Words<'a> = &'a (dyn Fn(u64) -> Option<u32> + Sync);

/// The functions' names, each by its number and by the address in it.
struct Names {
    all: Vec<String>,
    numbers: HashMap<String, usize>,
    places: HashMap<String, usize>,
}

impl Names {
    fn new(all: Vec<String>) -> Self {
        let mut numbers = HashMap::new();
        let mut places = HashMap::new();
        for (n, name) in all.iter().enumerate() {
            numbers.entry(name.clone()).or_insert(n);
            if let Some(at) = name.len().checked_sub(10).and_then(|at| name.get(at..)).filter(|end| end.starts_with("F_")) {
                places.entry(at.to_owned()).or_insert(n);
            }
        }
        Self { all, numbers, places }
    }

    fn at(&self, address: u64) -> Option<&String> {
        self.places.get(&format!("F_{address:08x}")).map(|&n| &self.all[n])
    }
}

struct Builder<'a> {
    abi: Abi,
    from: &'a Function,
    names: &'a Names,
    signatures: &'a HashMap<String, Signature>,
    words: Words<'a>,
    facts: &'a mut Facts,
    changed: bool,
    /// Where a word was read, and what is a value and so many bytes more: how a jump table's
    /// place is told.
    loaded: HashMap<ValueId, Value>,
    sums: HashMap<ValueId, (Value, i32)>,
    /// The sums of two values neither of which is a number.
    pairs: HashMap<ValueId, (Value, Value)>,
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
    /// What the function's own code has in the FPU's registers matters.
    floats: bool,
    /// Each return's `v1` and `f0`, which whoever calls may read.
    more_results: Vec<(usize, Value, Value)>,
    /// The comparisons of singles.
    orders: HashMap<ValueId, (FCond, Operand, Operand)>,
    /// The other form of what was only taken from a word for a single or back.
    casted: HashMap<ValueId, ValueId>,
    /// What is wrong, unless the joins find out more.
    unsettled: Option<String>,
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
                        Var::Register(r) => register_name(r).into_owned(),
                        Var::Slot(at) => format!("local_{:x}", at.unsigned_abs()),
                    };
                    let phi = self.out.new_value(&hint, type_of(var));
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

    /// A register of the FPU has a single, and all else words.
    fn write(&mut self, block: usize, var: Var, value: Value) {
        let value = match value {
            Value::Local(v) if self.is_single(v) != (type_of(var) == Type::Float) => {
                let operand = if self.is_single(v) { self.operand(block, value) } else { self.real(block, value) };
                operand.local().map_or(value, Value::Local)
            }
            _ => value,
        };
        self.held[block].insert(var, value);
    }

    fn is_single(&self, v: ValueId) -> bool {
        *self.out.value_type(v) == Type::Float
    }

    /// The same bits as a value of the other type.
    fn cast(&mut self, block: usize, v: ValueId) -> ValueId {
        if let Some(&other) = self.casted.get(&v) {
            return other;
        }
        let (from, to, hint) = if self.is_single(v) { (Type::Float, Type::I32, "bits") } else { (Type::I32, Type::Float, "f") };
        let inst = Inst::Cast { cast: Cast::Bitcast, from, value: Operand::Local(v), to };
        let out = self.emit(block, inst, hint).expect("a cast is a value");
        // What it is made of is there wherever it is.
        self.casted.insert(out, v);
        out
    }

    /// The value as a single.
    fn real(&mut self, block: usize, value: Value) -> Operand {
        let n = match value {
            Value::Const(n) => Operand::Int(n.into()),
            Value::Entry(Var::Register(r)) | Value::Lost(r, _) if single(r) => return self.plain_operand(block, value),
            _ => self.plain_operand(block, value),
        };
        match n {
            Operand::Local(v) if self.is_single(v) => n,
            Operand::Local(v) => Operand::Local(self.cast(block, v)),
            Operand::Int(n) if !f32::from_bits(n as u32).is_nan() => Operand::Float(f32::from_bits(n as u32).into()),
            other => {
                let inst = Inst::Cast { cast: Cast::Bitcast, from: Type::I32, value: other, to: Type::Float };
                Operand::Local(self.emit(block, inst, "f").expect("a cast is a value"))
            }
        }
    }

    /// The value as a word.
    fn operand(&mut self, block: usize, value: Value) -> Operand {
        match self.plain_operand(block, value) {
            Operand::Local(v) if self.is_single(v) => Operand::Local(self.cast(block, v)),
            other => other,
        }
    }

    /// The value as what it is.
    fn plain_operand(&mut self, block: usize, value: Value) -> Operand {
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
            Value::Entry(var @ Var::Register(r))
                if !single(r) && self.abi.argument(var) && self.facts.variadic.is_some_and(|first| self.abi.place(r) >= first) =>
            {
                let ptr = self.frame_address(block, self.abi.place(r), false);
                let load = Inst::Load { ty: Type::I32, ptr, align: 4, volatile: false };
                Operand::Local(self.emit(block, load, "arg").expect("a load is a value"))
            }
            // Where it goes back to: how the kernel tells who called.
            Value::Entry(Var::Register(RA)) if self.abi.allegrex => Operand::Local(self.intrinsic(block, "RETURNS_TO", &[], "caller")),
            Value::Entry(var) => {
                if let Some(&v) = self.entries.get(&var) {
                    return Operand::Local(v);
                }
                let hint = match var {
                    Var::Register(r) => register_name(r).into_owned(),
                    Var::Slot(at) if at >= self.abi.home => format!("arg{}", self.abi.number(var)),
                    Var::Slot(at) => format!("arg{}", at / 4),
                };
                let v = self.out.new_value(&hint, type_of(var));
                self.entries.insert(var, v);
                if !self.abi.argument(var) {
                    self.bad.insert(v, value);
                }
                Operand::Local(v)
            }
            Value::Lost(r, _) => {
                let v = self.out.new_value("lost", type_of(Var::Register(r)));
                self.bad.insert(v, value);
                Operand::Local(v)
            }
        }
    }

    /// Whether the function goes through its arguments from this one on.
    fn walks(&self, at: i32) -> bool {
        self.abi == O32 && matches!(at, 4 | 8) && (at..16).step_by(4).all(|at| self.facts.homed.contains(&at))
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
        // An address below all of the frame is what a loop counts from, and none of it: with room for
        // it the function would take more of a thread's stack than it did.
        let below = self.abi.allegrex && self.facts.deepest < 0 && at < self.facts.deepest;
        if at < self.facts.lowest && !below {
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
            && (self.abi == O32 || self.facts.variadic.is_none_or(|first| at < first))
            && (self.facts.saves.contains(&at)
                || !self.facts.memory.contains(&at)
                    && if at >= 0 { &self.facts.arguments } else { &self.facts.escaped }.is_none_or(|escaped| at < escaped))
    }

    fn load(&mut self, block: usize, ty: &Type, place: Place, hint: &str) -> Fallible<Value> {
        match place {
            // The kernel's register: every module sees the same one, as no compiler uses it.
            Place::Register(r @ (26 | 27)) if self.abi.allegrex => {
                if let Some(&value) = self.held[block].get(&Var::Register(r)) {
                    return Ok(value);
                }
                let value = Value::Local(self.intrinsic(block, if r == 26 { "K0" } else { "K1" }, &[], hint));
                self.write(block, Var::Register(r), value);
                Ok(value)
            }
            Place::Register(28) | Place::Gp if self.facts.global => Ok(Value::Local(self.intrinsic(block, "GP", &[], "gp"))),
            Place::Register(r) => Ok(self.read(block, Var::Register(r))),
            Place::Gp => Ok(self.held[0].get(&Var::Register(28)).copied().unwrap_or(Value::Entry(Var::Register(28)))),
            // Each instruction of a coprocessor looks first whether it is on.
            Place::System(_) if self.address.and_then(self.words).is_some_and(|word| word >> 21 != 0x200) => Ok(Value::Const(-1)),
            Place::System(n) => Ok(Value::Local(self.intrinsic(block, "MFC0", &[Operand::Int(n.into())], hint))),
            Place::Geometry(n @ 32..) => Ok(Value::Local(self.intrinsic(block, "CFC2", &[Operand::Int((n - 32).into())], hint))),
            Place::Geometry(n) => Ok(Value::Local(self.intrinsic(block, "MFC2", &[Operand::Int(n.into())], hint))),
            // A register's 64 bits on the stack are the word in their second half.
            Place::Memory(Value::Stack(at)) if self.abi.wide() && *ty == Type::I64 => {
                self.load(block, &Type::I32, Place::Memory(Value::Stack(at + 4)), hint)
            }
            Place::Memory(_) if self.abi.wide() && *ty == Type::I64 => Err("a load of 64 bits".to_owned()),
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
            Place::Register(28) if self.abi.allegrex => {
                let own = self.held[0].get(&Var::Register(28)).copied().unwrap_or(Value::Entry(Var::Register(28)));
                let value = self.value(value)?;
                if !self.facts.global {
                    if value == own {
                        return Ok(());
                    }
                    (self.facts.global, self.changed) = (true, true);
                }
                let value = self.operand(block, value);
                self.order_of(block, "SET_GP", &[value]);
                Ok(())
            }
            // The program's start gives `gp` its value for good, which C of it would leave out: the
            // value is the one the register is known to have, so the write looks like none.
            Place::Register(28) if self.abi.wide() => Err("it sets gp".to_owned()),
            Place::Register(r) => {
                let value = self.value(value)?;
                if let (SP, Value::Stack(at), true) = (r, value, self.abi.allegrex)
                    && at < self.facts.deepest
                {
                    (self.facts.deepest, self.facts.lowest) = (at, 0);
                    self.changed = true;
                }
                self.write(block, Var::Register(r), value);
                if self.abi.allegrex && matches!(r, 26 | 27) {
                    let value = self.operand(block, value);
                    self.order_of(block, if r == 26 { "SET_K0" } else { "SET_K1" }, &[value]);
                }
                Ok(())
            }
            Place::Gp if self.abi.wide() => Err("it sets gp".to_owned()),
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
            Place::Memory(Value::Stack(at)) if self.abi.wide() && *ty == Type::I64 => {
                if self.is_wide(value) {
                    return Err("a store of 64 bits".to_owned());
                }
                // The half before the word is its sign, which nothing reads by itself.
                let kept = matches!(self.value(value)?, Value::Entry(Var::Register(r)) if saved(r));
                if kept && at < 0 && self.facts.saves.insert(at) {
                    self.facts.memory.remove(&at);
                    self.changed = true;
                }
                self.store(block, &Type::I32, value, Place::Memory(Value::Stack(at + 4)))
            }
            Place::Memory(_) if self.abi.wide() && *ty == Type::I64 => Err("a store of 64 bits".to_owned()),
            Place::Memory(Value::Stack(at)) => {
                let value = self.value(value)?;
                if *ty == Type::I32
                    && matches!(value, Value::Entry(var @ Var::Register(r)) if !single(r) && self.abi.argument(var) && at == self.abi.place(r))
                {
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
                let register = match indices[..] {
                    [(_, Operand::Int(0)), (_, Operand::Int(0)), (_, Operand::Int(n))] => n as u8,
                    [(_, Operand::Int(0)), (_, Operand::Int(3)), (_, Operand::Int(n @ 0..=31))] if self.abi.allegrex => F0 + n as u8,
                    [(_, Operand::Int(0)), (_, Operand::Int(2)), (_, Operand::Int(0))] if self.abi.allegrex => FCC,
                    _ => return Err("a part of the state that is no register".to_owned()),
                };
                self.pointers.insert(result.expect("an address is a value"), Place::Register(register));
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
                    (Cast::Bitcast, Type::Int(32), Type::Float) | (Cast::Bitcast, Type::Float, Type::Int(32)) => {
                        let value = self.value(value)?;
                        self.values.insert(result, value);
                    }
                    (Cast::SIToFP, Type::Int(32), Type::Float) => {
                        let value = self.value(value)?;
                        let value = self.operand(block, value);
                        let inst = Inst::Cast { cast: Cast::SIToFP, from: Type::I32, value, to: Type::Float };
                        let v = self.emit(block, inst, "f").expect("a cast is a value");
                        self.values.insert(result, Value::Local(v));
                    }
                    // The condition, from where it was put.
                    (Cast::Trunc, Type::Int(8), Type::Int(1))
                        if let Value::Local(v) = self.value(value)?
                            && let Some(&truth) = self.truths.get(&v) =>
                    {
                        self.values.insert(result, truth);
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
                    if !self.abi.allegrex {
                        return Err("a comparison of 64 bits".to_owned());
                    }
                    let (lhs, rhs) = (self.wide_operand(block, lhs)?, self.wide_operand(block, rhs)?);
                    let v = self.emit(block, Inst::ICmp { cond: *cond, ty: Type::I64, lhs, rhs }, &hint).expect("a comparison is a value");
                    set(self, Value::Local(v));
                    return Ok(());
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
            Inst::FCmp { cond, ty: Type::Float, lhs, rhs } => {
                let (a, b) = (self.value(lhs)?, self.value(rhs)?);
                let (a, b) = (self.real(block, a), self.real(block, b));
                let v = self.order(block, *cond, a, b, &hint);
                set(self, v);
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
            Inst::Call { callee: Callee::Direct(name), args, .. } if self.abi.allegrex && name == "llvm.sqrt.f32" => {
                let value = self.value(&args.first().ok_or("a root of nothing")?.1)?;
                let root = self.of_single(block, "SQRT", value, Type::Float);
                set(self, root);
            }
            Inst::Call { callee: Callee::Direct(name), args, .. } if name == "ra_allegrex_float" => {
                let [(_, Operand::Int(word)), (_, value)] = &args[..] else { return Err("a word that is not known".to_owned()) };
                let word = match word & 63 {
                    12 => "ROUND",
                    13 => "TRUNC",
                    14 => "CEIL",
                    15 => "FLOOR",
                    _ => "CVT",
                };
                let value = self.value(value)?;
                let got = self.of_single(block, word, value, Type::I32);
                set(self, got);
            }
            Inst::Call { callee: Callee::Direct(name), args, .. } if self.abi.allegrex && allegrex_word(name).is_some() => {
                let mut values = Vec::new();
                for (_, arg) in args {
                    let value = self.value(arg)?;
                    values.push(self.operand(block, value));
                }
                let mut word = allegrex_word(name).unwrap_or_default();
                // A rotation says its word twice.
                if name == "llvm.fshr.i32" {
                    if values[0] == values[1] {
                        values.remove(1);
                    } else {
                        word = "FSHR";
                    }
                }
                if word.is_empty() {
                    let Some(Operand::Int(word)) = values.first().cloned() else { return Err("a word that is not known".to_owned()) };
                    let (word, numbers) = system_word(word as u32).ok_or("it goes back from an exception")?;
                    values.splice(..1, numbers.into_iter().map(|n| Operand::Int(n.into())));
                    if result.is_none() {
                        self.order_of(block, word, &values);
                        return Ok(());
                    }
                    let got = self.intrinsic(block, word, &values, &hint);
                    set(self, Value::Local(got));
                    return Ok(());
                }
                let got = self.intrinsic(block, word, &values, &hint);
                set(self, Value::Local(got));
            }
            Inst::Call { callee: Callee::Direct(name), args, .. } => self.call(block, name, args)?,
            other => return Err(format!("the instruction {other:?}").chars().take(60).collect()),
        }
        Ok(())
    }

    /// The 64 bits of a value: its own, or those of the word it is the extension of.
    fn wide_operand(&mut self, block: usize, operand: &Operand) -> Fallible<Operand> {
        if let Operand::Int(_) = operand {
            return Ok(operand.clone());
        }
        let value = self.value(operand)?;
        let value = self.operand(block, value);
        if self.is_wide(operand) {
            return Ok(value);
        }
        let cast = if self.is_unsigned(operand) { Cast::ZExt } else { Cast::SExt };
        let inst = Inst::Cast { cast, from: Type::I32, value, to: Type::I64 };
        Ok(Operand::Local(self.emit(block, inst, "x").expect("a cast is a value")))
    }

    /// An instruction of the FPU on one single.
    fn of_single(&mut self, block: usize, name: &str, value: Value, to: Type) -> Value {
        let value = self.real(block, value);
        let fn_ty = FnType::new(to, vec![Type::Float]);
        let inst = Inst::Call { fn_ty, callee: Callee::Direct(name.to_owned()), args: vec![(Type::Float, value)], tail: false };
        Value::Local(self.emit(block, inst, "f").expect("it has a result"))
    }

    fn order(&mut self, block: usize, cond: FCond, lhs: Operand, rhs: Operand, hint: &str) -> Value {
        let inst = Inst::FCmp { cond, ty: Type::Float, lhs: lhs.clone(), rhs: rhs.clone() };
        let v = self.emit(block, inst, hint).expect("a comparison is a value");
        self.orders.insert(v, (cond, lhs, rhs));
        Value::Local(v)
    }

    /// The arithmetic of singles, and what the FPU does to one's sign, if this is any.
    fn singles(&mut self, block: usize, op: BinOp, ty: &Type, a: Value, b: Value, hint: &str) -> Option<Value> {
        if *ty == Type::Float {
            let (lhs, rhs) = (self.real(block, a), self.real(block, b));
            return self.emit(block, Inst::Bin { op, ty: Type::Float, lhs, rhs }, "f").map(Value::Local);
        }
        let order = |me: &Self, value: Value| if let Value::Local(v) = value { me.orders.get(&v).cloned() } else { None };
        match (op, order(self, a), b) {
            (BinOp::Xor, Some((cond, lhs, rhs)), Value::Const(1)) => Some(self.order(block, against(cond), lhs, rhs, hint)),
            (BinOp::Or, Some((x, lhs, rhs)), b) => {
                let (y, ..) = order(self, b).filter(|(_, l, r)| *l == lhs && *r == rhs)?;
                let both = match (x, y) {
                    (FCond::Oeq, FCond::Olt) | (FCond::Olt, FCond::Oeq) => FCond::Ole,
                    (FCond::Uno, FCond::Oeq) => FCond::Ueq,
                    (FCond::Uno, FCond::Olt) => FCond::Ult,
                    (FCond::Ueq, FCond::Olt) => FCond::Ule,
                    _ => return None,
                };
                Some(self.order(block, both, lhs, rhs, hint))
            }
            (BinOp::And | BinOp::Xor, ..) if self.abi.allegrex => match self.address.and_then(self.words)? {
                word if word & 0xffff_003f == 0x4600_0005 => Some(self.of_single(block, "ABS", a, Type::Float)),
                word if word & 0xffff_003f == 0x4600_0007 => Some(self.of_single(block, "NEG", a, Type::Float)),
                _ => None,
            },
            _ => None,
        }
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
        if self.abi.allegrex && *ty == Type::I64 && !self.is_wide(lhs) && !self.is_wide(rhs) {
            // A half of nothing leaves the other: the high one is moved up, the low one is put to it.
            let (a, b) = (self.value(lhs)?, self.value(rhs)?);
            let left = match (op, a, b) {
                // A sum of products of which only the low word is read starts with whatever `hi` has.
                (BinOp::Shl, Value::Lost(HI, _) | Value::Entry(Var::Register(HI)), _) => Some((Value::Const(0), rhs)),
                (BinOp::Shl, Value::Const(0), _) => Some((a, lhs)),
                (BinOp::Or, Value::Const(0), _) => Some((b, rhs)),
                (BinOp::Or, _, Value::Const(0)) => Some((a, lhs)),
                _ => None,
            };
            if let Some((value, of)) = left {
                if self.is_unsigned(of) {
                    self.unsigned.insert(result);
                }
                self.values.insert(result, value);
                return Ok(());
            }
        }
        if self.abi.allegrex
            && *ty == Type::I64
            && (self.is_wide(lhs) || self.is_wide(rhs) || !matches!(op, BinOp::And | BinOp::Or | BinOp::Xor))
        {
            let (lhs, rhs) = (self.wide_operand(block, lhs)?, self.wide_operand(block, rhs)?);
            let v = self.emit(block, Inst::Bin { op, ty: Type::I64, lhs, rhs }, hint).expect("a sum is a value");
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
        if let Some(value) = self.singles(block, op, ty, a, b, hint) {
            self.values.insert(result, value);
            return Ok(());
        }
        if let (BinOp::Shl, Value::Entry(var), Value::Const(1..)) = (op, a, b)
            && self.abi.argument(var)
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
            (BinOp::Add, a, b) => {
                self.pairs.insert(v, (a, b));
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
                    && let Some(known) = self.names.at(at)
                {
                    known.clone()
                } else {
                    target = Some(value);
                    String::new()
                }
            }
            // After a `break`, which the header has a word for.
            "ra_trap" if self.abi.allegrex => {
                let broke = self.address.and_then(self.words).is_some_and(|word| word & 0xfc00_003f == 13);
                return if broke { Ok(()) } else { Err("it goes on where no code was found".to_owned()) };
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
        if signature.is_some() {
            self.facts.asked.insert(callee.clone());
        }
        let Value::Stack(sp) = self.read(block, Var::Register(SP)) else { return Err("a stack that is not followed".to_owned()) };
        let variadic = signature.as_ref().is_some_and(|s| s.variadic);
        let known = signature.as_ref().filter(|s| (s.kept.is_none() || s.known) && !s.variadic).map(|s| s.params);
        // A structure given by its value is put where the arguments go, by a loop or a part at a
        // time: all of it is given on, up to the first word that is none of it.
        let whole = self.abi == O32 && variadic && sp + 12 < 0 && (1..4).all(|n| !self.slot(sp + 4 * n));
        let registers = usize::from(self.abi.registers);
        let mut passed = Vec::new();
        for n in 0..known.unwrap_or(if whole { 64 } else { 16 }) {
            let value = if n < registers {
                self.read(block, Var::Register(A0 + n as u8))
            } else {
                let at = sp + self.abi.home + self.abi.word * (n - registers) as i32 + self.abi.low();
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
            // What was moved there out of another register is meant: a thread's end hands on what
            // the thread gave.
            let meant = |r: u8| self.abi.allegrex && n < registers && r != A0 + n as u8;
            let nothing = match value {
                Value::Lost(r, _) | Value::Entry(Var::Register(r)) if meant(r) => false,
                Value::Lost(..) => true,
                Value::Entry(var @ Var::Register(_)) => !self.abi.argument(var),
                Value::Entry(var @ Var::Slot(_)) => !self.abi.argument(var) || known.is_none() && n >= registers,
                _ => false,
            };
            if nothing && known.is_none() && n >= registers {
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
            let operand = match value {
                Some(value) => self.given(block, value),
                // Whatever the register has.
                None if self.abi.allegrex => Operand::Local(self.intrinsic(block, "ANY", &[], "any")),
                None => Operand::Int(0),
            };
            arguments.push((Type::I32, operand));
        }
        let mut singles = Vec::new();
        let takes = signature.as_ref().filter(|_| known.is_some() || variadic).map(|s| s.floats);
        for n in 0..takes.unwrap_or(if self.floats { FLOATS } else { 0 }) as u8 {
            let value = self.read(block, Var::Register(F12 + n));
            let nothing = match value {
                Value::Lost(r, _) => r == F12 + n || !single(r),
                Value::Entry(var) => !self.abi.argument(var),
                _ => false,
            };
            singles.push((!nothing).then_some(value));
        }
        while takes.is_none() && singles.last().is_some_and(Option::is_none) {
            singles.pop();
        }
        // The names of functions that are not known say nothing of what they take, and C would
        // make doubles of the singles.
        if let Some(signature) = signature.as_ref().filter(|_| takes.is_none() && !singles.is_empty()) {
            target = Some(Value::Const((signature.at as u32).cast_signed()));
        }
        // One that takes any number has its singles right after the words it names: what comes
        // after those is any number of words, and C would make doubles of singles there.
        let named = signature.as_ref().filter(|_| variadic && self.abi.allegrex).map(|s| s.params);
        if let Some(named) = named {
            while arguments.len() < named {
                arguments.push((Type::I32, Operand::Local(self.intrinsic(block, "ANY", &[], "any"))));
            }
        }
        let mut given = Vec::new();
        for value in singles {
            let operand = match value {
                Some(value) => self.real(block, value),
                None => {
                    let fn_ty = FnType::new(Type::Float, vec![]);
                    let any = Inst::Call { fn_ty, callee: Callee::Direct("ANYF".to_owned()), args: vec![], tail: false };
                    Operand::Local(self.emit(block, any, "any").expect("it has a result"))
                }
            };
            given.push((Type::Float, operand));
        }
        let named = named.map(|named| named + given.len());
        let after = named.map_or(arguments.len(), |named| named - given.len());
        arguments.splice(after..after, given);
        let number = match &signature {
            Some(_) => self.names.numbers.get(&callee).map_or(u32::MAX, |&n| n as u32),
            None if self.abi.allegrex => POINTER | (self.address.unwrap_or(0) as u32 & 0x0fff_ffff),
            None => u32::MAX,
        };
        let asked = |r: u8, says: fn(&Signature) -> bool| signature.as_ref().map_or(self.facts.results.contains(&(number, r)), says);
        let (long, float) = (asked(V1, |s| s.long), asked(F0, |s| s.float));
        let ret = match (long, float) {
            (true, false) => Type::I64,
            (false, true) => Type::Float,
            (true, true) => return Err("a call that gives a single and 64 bits".to_owned()),
            _ if signature.as_ref().is_none_or(|s| s.returns || s.kept.is_some() && !s.known) => Type::I32,
            _ => Type::Void,
        };
        let mut fn_ty = FnType::new(ret, arguments.iter().map(|(ty, _)| ty.clone()).collect());
        if variadic {
            fn_ty.params.truncate(named.unwrap_or_else(|| signature.as_ref().map_or(0, |s| s.params)));
            fn_ty.varargs = true;
        }
        let callee = match target {
            Some(at) => Callee::Indirect(self.memory(block, at)),
            None => Callee::Direct(callee),
        };
        let result = self.emit(block, Inst::Call { fn_ty, callee, args: arguments, tail: false }, "got");
        for r in (1..=15).chain([24, 25, 32, 33, RA]) {
            self.write(block, Var::Register(r), Value::Lost(r, number));
        }
        if self.abi.allegrex {
            for r in [26, 27] {
                self.held[block].remove(&Var::Register(r));
            }
        }
        if self.floats {
            for r in (F0..F0 + 20).chain([FCC]) {
                self.write(block, Var::Register(r), Value::Lost(r, number));
            }
        }
        match result {
            Some(result) if float => self.write(block, Var::Register(F0), Value::Local(result)),
            Some(result) if long => {
                let low = Inst::Cast { cast: Cast::Trunc, from: Type::I64, value: Operand::Local(result), to: Type::I32 };
                let low = self.emit(block, low, "low").expect("a cast is a value");
                let high = Inst::Bin { op: BinOp::LShr, ty: Type::I64, lhs: Operand::Local(result), rhs: Operand::Int(32) };
                let high = self.emit(block, high, "upper").expect("a shift is a value");
                let high = Inst::Cast { cast: Cast::Trunc, from: Type::I64, value: Operand::Local(high), to: Type::I32 };
                let high = self.emit(block, high, "high").expect("a cast is a value");
                self.write(block, Var::Register(V0), Value::Local(low));
                self.write(block, Var::Register(V1), Value::Local(high));
            }
            Some(result) => self.write(block, Var::Register(V0), Value::Local(result)),
            None => {}
        }
        Ok(())
    }

    fn go(&mut self) -> Fallible<()> {
        for at in self.order.clone() {
            // One before it is gone through already and has it: asked for later, two loops would
            // each have the other say what it is.
            self.read(at, Var::Register(SP));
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
                    let left = self.read(at, Var::Register(SP));
                    if left != Value::Stack(0) {
                        let why = format!("it leaves another stack at {:#x}", self.address.unwrap_or(0));
                        // It may come from a register that has kept it over a loop, of which the
                        // joins have yet to say so.
                        if !matches!(left, Value::Local(_)) {
                            return Err(why);
                        }
                        self.unsettled.get_or_insert(why);
                    }
                    let singles = if self.floats { F0 + 20..FCC } else { 0..0 };
                    for r in (16..=23).chain([30]).chain(singles) {
                        let value = self.read(at, Var::Register(r));
                        if value != Value::Entry(Var::Register(r)) {
                            if !matches!(value, Value::Local(_)) {
                                return Err("it leaves a register its caller keeps".to_owned());
                            }
                            self.left.push(value);
                        }
                    }
                    let value = self.read(at, Var::Register(V0));
                    let own = self.signatures.get(&self.from.name);
                    let (float, long) = (own.is_some_and(|s| s.float), own.is_some_and(|s| s.long));
                    if float {
                        let value = self.read(at, Var::Register(F0));
                        Terminator::Ret(Some((Type::Float, self.real(at, value))))
                    } else if long {
                        let high = self.read(at, Var::Register(V1));
                        let (low, high) = (self.operand(at, value), self.operand(at, high));
                        let whole = self.whole(at, low, high);
                        Terminator::Ret(Some((Type::I64, whole)))
                    } else {
                        let argument = matches!(value, Value::Entry(var) if self.abi.argument(var));
                        let given = argument || !matches!(value, Value::Entry(_) | Value::Lost(..));
                        let value = if given { self.operand(at, value) } else { Operand::Undef };
                        if self.abi.allegrex {
                            let exported = own.is_some_and(|s| s.exported);
                            let high = if exported { self.read(at, Var::Register(V1)) } else { Value::Lost(V1, 0) };
                            let single = if self.floats { self.read(at, Var::Register(F0)) } else { Value::Lost(F0, 0) };
                            self.more_results.push((at, high, single));
                        }
                        Terminator::Ret(Some((Type::I32, value)))
                    }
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

    /// The 64 bits two words are.
    fn whole(&mut self, block: usize, low: Operand, high: Operand) -> Operand {
        let fn_ty = FnType::new(Type::I64, vec![Type::I32; 2]);
        let args = vec![(Type::I32, low), (Type::I32, high)];
        let both = Inst::Call { fn_ty, callee: Callee::Direct("PAIR".to_owned()), args, tail: false };
        Operand::Local(self.emit(block, both, "both").expect("it has a result"))
    }

    /// Whether a block only says that a division has no result: by zero, or of the lowest number
    /// by minus one.
    fn checks(&self, block: BlockId) -> bool {
        let block = &self.from.blocks[block.0 as usize];
        block.terminator == Terminator::Unreachable
            && block.address.and_then(self.words).is_some_and(|word| word == 0x0007_000d || word == 0x0006_000d)
    }

    /// The one address the function names where a table of `entries` words has all of `blocks` and
    /// nothing else.
    fn table_of(&self, blocks: &HashMap<u64, BlockId>, entries: u64) -> Option<i32> {
        let is = |&at: &i32| {
            let word = |n: u64| (self.words)(u64::from(at.cast_unsigned()) + 4 * n).map(|word| canonical(word.into()));
            let has = (0..entries).map(word).collect::<Option<HashSet<u64>>>();
            at & 3 == 0 && has.is_some_and(|has| has.len() == blocks.len() && has.iter().all(|to| blocks.contains_key(to)))
        };
        let held = self.held.iter().flat_map(HashMap::values);
        let number = |value: &Value| if let Value::Const(n) = value { Some(*n) } else { None };
        let named: HashSet<i32> = self.values.values().chain(held).filter_map(number).collect();
        let mut found = named.into_iter().filter(is);
        found.next().filter(|_| found.next().is_none())
    }

    /// The choice a jump through a table is, by what the table is indexed with.
    fn table(&mut self, at: usize, value: Value, cases: &[(i128, BlockId)]) -> Fallible<Terminator> {
        let local = |value: Value| if let Value::Local(v) = value { Some(v) } else { None };
        let place = local(value).and_then(|v| self.loaded.get(&v).copied()).and_then(local);
        let place = place.ok_or("a jump table that is not followed")?;
        let product = |value: Value| local(value).and_then(|v| self.products.get(&v).copied());
        let ((index, by), table) = match (self.sums.get(&place), self.pairs.get(&place)) {
            (Some(&(scaled, table)), _) => (product(scaled).ok_or("a jump table with no index")?, Some(table)),
            // Its address is in the frame, or in a register that is not only its own.
            (None, Some(&(a, b))) => (product(a).or_else(|| product(b)).ok_or("a jump table with no index")?, None),
            _ => return Err("a jump table that is not followed".to_owned()),
        };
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
        let table = match table {
            Some(table) => table,
            None => self.table_of(&blocks, bound.ok_or("a jump table that is not followed")?).ok_or("a jump table that is not followed")?,
        };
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

    /// Says that a phi is only `value`; whether that makes a register an address in the frame.
    fn settle(&mut self, phi: usize, value: Value, same: &mut HashMap<ValueId, Value>) -> bool {
        let (block, var, phi) = self.phis[phi];
        same.insert(phi, value);
        if matches!(value, Value::Local(_)) || self.facts.at.insert((block, var), value) == Some(value) {
            return false;
        }
        self.changed = true;
        matches!((var, value), (Var::Register(_), Value::Stack(_)))
    }

    /// The phis that have only each other and one value besides, with that value: what a register
    /// nothing writes is where loops go into each other.
    fn rings(&self, incoming: &[Vec<(Value, usize)>], resolve: impl Fn(Value) -> Value) -> Vec<(usize, Value)> {
        // Each is taken for any value there is until one comes to it, and for its own once two do.
        let mut states: HashMap<ValueId, Option<Value>> = HashMap::new();
        for &(.., phi) in &self.phis {
            if resolve(Value::Local(phi)) == Value::Local(phi) {
                states.insert(phi, None);
            }
        }
        loop {
            let mut more = false;
            for (n, &(.., phi)) in self.phis.iter().enumerate() {
                let Some(&state) = states.get(&phi) else { continue };
                let own = Value::Local(phi);
                if state == Some(own) {
                    continue;
                }
                let mut next = state;
                for &(value, _) in &incoming[n] {
                    let value = resolve(value);
                    let value = if let Value::Local(v) = value { states.get(&v).copied().unwrap_or(Some(value)) } else { Some(value) };
                    if value.is_some() && next.is_some() && value != next {
                        next = Some(own);
                        break;
                    }
                    next = next.or(value);
                }
                if next != state {
                    states.insert(phi, next);
                    more = true;
                }
            }
            if !more {
                break;
            }
        }
        let only = |(n, &(.., phi)): (usize, &(usize, Var, ValueId))| {
            let value = states.get(&phi).copied().flatten()?;
            (value != Value::Local(phi)).then_some((n, value))
        };
        self.phis.iter().enumerate().filter_map(only).collect()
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
        // A register that is an address in the frame over a join was found.
        let mut framed = false;
        loop {
            let mut more = false;
            for n in 0..self.phis.len() {
                let (.., phi) = self.phis[n];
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
                    more = true;
                    framed |= self.settle(n, value, &mut same);
                }
            }
            if !more {
                for (n, value) in self.rings(&incoming, |value| resolve(&same, value)) {
                    more = true;
                    framed |= self.settle(n, value, &mut same);
                }
            }
            if !more {
                break;
            }
        }
        if framed {
            // What was written by such a register went for memory of any kind until now, and what
            // was said of the frame's words without it does not hold.
            self.facts.at.retain(|(_, var), value| matches!((var, value), (Var::Register(_), Value::Stack(_))));
        }
        if self.changed {
            return Ok(same);
        }
        if let Some(why) = self.unsettled.take() {
            return Err(why);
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
        self.results(&same, &incoming);
        for (n, (block, var, phi)) in self.phis.clone().into_iter().enumerate() {
            if same.contains_key(&phi) {
                continue;
            }
            let ty = type_of(var);
            let mut values = Vec::new();
            for &(value, from) in &incoming[n] {
                let operand = match resolve(&same, value) {
                    Value::Entry(var) if !self.abi.argument(var) => Operand::Undef,
                    // One of a call's results: it is asked for if anything comes of it.
                    Value::Lost(r @ (V1 | F0), _) if self.abi.allegrex && ty == type_of(Var::Register(r)) => {
                        self.plain_operand(from, value)
                    }
                    Value::Lost(..) => Operand::Undef,
                    value if ty == Type::Float => self.real(from, value),
                    value => self.operand(from, value),
                };
                values.push((operand, BlockId(from as u32)));
            }
            let inst = Inst::Phi { ty, incoming: values };
            self.code[block].insert(0, Instruction { result: Some(phi), inst, address: None });
        }
        Ok(same)
    }

    /// What the returns leave in `v1` and `f0`, where all of them leave something the function made:
    /// who calls it that is not seen here may read it.
    fn results(&mut self, same: &HashMap<ValueId, Value>, incoming: &[Vec<(Value, usize)>]) {
        let phis: HashMap<ValueId, usize> = self.phis.iter().enumerate().map(|(n, &(_, _, phi))| (phi, n)).collect();
        let made = |value: Value, says: fn(i32) -> bool| {
            let mut seen = HashSet::new();
            let mut left = vec![value];
            while let Some(value) = left.pop() {
                let Value::Local(v) = value else {
                    if matches!(value, Value::Const(n) if says(n)) {
                        continue;
                    }
                    return false;
                };
                if !seen.insert(v) {
                    continue;
                }
                if let Some(&value) = same.get(&v) {
                    left.push(value);
                } else if let Some(&n) = phis.get(&v) {
                    left.extend(incoming[n].iter().map(|&(value, _)| value));
                }
            }
            true
        };
        let all = std::mem::take(&mut self.more_results);
        let first = all.iter().all(|&(at, ..)| !matches!(&self.ends[at], Terminator::Ret(Some((_, Operand::Undef)))));
        let long = first && !all.is_empty() && all.iter().all(|&(_, high, _)| made(high, |n| matches!(n, 0 | -1)));
        let float = !all.is_empty() && all.iter().all(|&(.., single)| made(single, |_| true));
        for (at, high, single) in all {
            let Terminator::Ret(Some((_, mut value))) = self.ends[at].clone() else { continue };
            let mut ty = Type::I32;
            if long {
                let high = self.operand(at, high);
                value = self.whole(at, value, high);
                ty = Type::I64;
            }
            if float {
                let single = self.real(at, single);
                if value == Operand::Undef {
                    value = Operand::Local(self.intrinsic(at, "ANY", &[], "any"));
                }
                let fn_ty = FnType::new(ty.clone(), vec![ty.clone(), Type::Float]);
                let args = vec![(ty.clone(), value), (Type::Float, single)];
                let name = if long { "WITH_F0_LONG" } else { "WITH_F0" };
                let both = Inst::Call { fn_ty, callee: Callee::Direct(name.to_owned()), args, tail: false };
                value = Operand::Local(self.emit(at, both, "both").expect("it has a result"));
            }
            self.ends[at] = Terminator::Ret(Some((ty, value)));
        }
    }
}

/// What a variable has: a single, or a word.
fn type_of(var: Var) -> Type {
    match var {
        Var::Register(r) if single(r) => Type::Float,
        _ => Type::I32,
    }
}

/// Reads and writes of memory that only take a single for a word are ones of a single.
fn single_accesses(f: &mut Function) {
    let mut uses: HashMap<ValueId, usize> = HashMap::new();
    let mut singles: HashMap<ValueId, Operand> = HashMap::new();
    let mut words: HashMap<ValueId, ValueId> = HashMap::new();
    for block in &f.blocks {
        for v in block.instrs.iter().flat_map(|i| i.inst.uses()).chain(block.terminator.operands().into_iter().filter_map(Operand::local)) {
            *uses.entry(v).or_default() += 1;
        }
        for i in &block.instrs {
            if let (Some(result), Inst::Cast { cast: Cast::Bitcast, from, value, .. }) = (i.result, &i.inst) {
                if *from == Type::Float {
                    singles.insert(result, value.clone());
                } else if let Operand::Local(v) = value {
                    words.insert(*v, result);
                }
            }
        }
    }
    let mut map: HashMap<ValueId, Operand> = HashMap::new();
    let mut loads = Vec::new();
    for (at, block) in f.blocks.iter().enumerate() {
        for (n, i) in block.instrs.iter().enumerate() {
            if let (Some(result), Inst::Load { ty: Type::Int(32), .. }) = (i.result, &i.inst)
                && uses.get(&result) == Some(&1)
                && let Some(&word) = words.get(&result)
            {
                loads.push((at, n, word));
            }
        }
    }
    for (at, n, word) in loads {
        let v = f.new_value("f", Type::Float);
        let i = &mut f.blocks[at].instrs[n];
        i.result = Some(v);
        if let Inst::Load { ty, .. } = &mut i.inst {
            *ty = Type::Float;
        }
        map.insert(word, Operand::Local(v));
    }
    for i in f.blocks.iter_mut().flat_map(|b| &mut b.instrs) {
        if let Inst::Store { ty: ty @ Type::Int(32), value, .. } = &mut i.inst
            && let Operand::Local(v) = value
            && let Some(single) = singles.get(v)
        {
            *ty = Type::Float;
            *value = single.clone();
        }
    }
    let gone: HashSet<ValueId> = map.keys().copied().collect();
    for block in &mut f.blocks {
        block.instrs.retain(|i| i.result.is_none_or(|v| !gone.contains(&v)));
    }
    f.replace_uses(&map);
    clean(f);
}

/// Goes through `from` once more with what is known, and gives the function when there is nothing
/// new to know.
fn once(
    abi: Abi,
    from: &Function,
    names: &Names,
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
        abi,
        from,
        names,
        signatures,
        words,
        facts,
        changed: false,
        loaded: HashMap::new(),
        sums: HashMap::new(),
        pairs: HashMap::new(),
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
        floats: abi.allegrex && uses_floats(from),
        more_results: vec![],
        orders: HashMap::new(),
        casted: HashMap::new(),
        unsettled: None,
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
    if abi.wide() && b.facts.arguments.is_some() {
        return Err("it takes the address of an argument".to_owned());
    }
    if abi == EABI && b.facts.variadic.is_none() && (b.facts.escaped.is_some() || b.facts.arguments.is_some()) {
        let homed = &b.facts.homed;
        let run = (1..=i32::from(abi.registers)).take_while(|n| homed.contains(&(abi.home - 4 * n))).count() as i32;
        if run > 0 && run < i32::from(abi.registers) {
            b.facts.variadic = Some(abi.home - 4 * run);
            b.facts.at.clear();
            return Ok(None);
        }
    }
    if let (O32, Some(first @ (4 | 8))) = (abi, b.facts.arguments)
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
        for at in (abi.home..b.facts.highest).step_by(4) {
            let start = b.code[0].len();
            let value = b.operand(0, Value::Entry(Var::Slot(at)));
            let ptr = b.frame_address(0, at, false);
            b.emit(0, Inst::Store { ty: Type::I32, value, ptr, align: 4, volatile: false }, "");
            first.extend(b.code[0].split_off(start));
        }
    }
    let variadic = b.facts.variadic;
    if let (Some(more), Some(from)) = (b.more, variadic) {
        let last = b.operand(0, Value::Entry(Var::Register(A0 + ((from - abi.first()) / 4) as u8 - 1)));
        let fn_ty = FnType::new(Type::I32, vec![Type::I32]);
        let inst = Inst::Call { fn_ty, callee: Callee::Direct("MORE".to_owned()), args: vec![(Type::I32, last)], tail: false };
        first.insert(0, Instruction { result: Some(more), inst, address: None });
    }
    b.code[0].splice(0..0, first);
    let mut map = HashMap::new();
    for (&phi, &value) in &same {
        let operand = if b.is_single(phi) { b.real(0, value) } else { b.operand(0, value) };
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
    if abi.allegrex {
        single_accesses(&mut out);
    }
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
                    } else if let Value::Lost(r @ (V1 | F0), callee) = *value
                        && abi.allegrex
                    {
                        return ask(facts, r, callee);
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
                if let Value::Lost(r @ (V1 | F0), callee) = *value
                    && abi.allegrex
                {
                    return ask(facts, r, callee);
                }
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
    let given: BTreeMap<usize, ValueId> = entries
        .iter()
        .filter(|&(&var, v)| used.contains(v) && abi.argument(var) && type_of(var) == Type::I32)
        .map(|(&var, &v)| (abi.number(var), v))
        .collect();
    let singles: BTreeMap<usize, ValueId> = entries
        .iter()
        .filter_map(|(var, &v)| if let Var::Register(r) = var { Some((*r, v)) } else { None })
        .filter(|&(r, v)| single(r) && used.contains(&v) && abi.argument(Var::Register(r)))
        .map(|(r, v)| (usize::from(r - F12), v))
        .collect();
    let params = match variadic {
        Some(first) => ((first - abi.first()) / 4) as usize,
        None => given.keys().last().map_or(0, |n| n + 1),
    };
    if params > 48 {
        return Err("arguments without end".to_owned());
    }
    for n in 0..params {
        let v = given.get(&n).copied().unwrap_or_else(|| out.new_value("unused", Type::I32));
        out.params.push(v);
    }
    let floats = singles.keys().last().map_or(0, |n| n + 1);
    for n in 0..floats {
        let v = singles.get(&n).copied().unwrap_or_else(|| out.new_value("unused", Type::Float));
        out.params.push(v);
    }
    let gives = out.blocks.iter().find_map(|b| if let Terminator::Ret(Some((ty, _))) = &b.terminator { Some(ty.clone()) } else { None });
    let gives = gives.unwrap_or(Type::Void);
    let long = gives == Type::I64;
    out.ty = FnType::new(gives, parameters(params, floats));
    out.ty.varargs = variadic.is_some();
    // The first block is the entry's whatever its number is; the numbers go up from it.
    Ok(Some(Real { function: out, params, floats, returns, long, variadic: variadic.is_some() }))
}

fn parameters(words: usize, floats: usize) -> Vec<Type> {
    let mut all = vec![Type::I32; words];
    all.resize(words + floats, Type::Float);
    all
}

/// What a call left in a register is read: a pointer's result is known by that from the next time
/// on, and a function's by its signature.
fn ask(facts: &mut Facts, register: u8, callee: u32) -> Fallible<Option<Real>> {
    if callee & POINTER != 0 && callee != u32::MAX && facts.results.insert((callee, register)) {
        return Ok(None);
    }
    Err(lost(Value::Lost(register, callee)))
}

/// Whether the function's code has anything to do with the FPU.
fn uses_floats(f: &Function) -> bool {
    f.blocks.iter().flat_map(|b| &b.instrs).any(|i| {
        matches!(&i.inst, Inst::Gep { base_ty: Type::Named(name), indices, .. }
            if name == "State" && matches!(indices.get(1), Some((_, Operand::Int(3)))))
    })
}

fn against(cond: FCond) -> FCond {
    match cond {
        FCond::Oeq => FCond::Une,
        FCond::Ogt => FCond::Ule,
        FCond::Oge => FCond::Ult,
        FCond::Olt => FCond::Uge,
        FCond::Ole => FCond::Ugt,
        FCond::One => FCond::Ueq,
        FCond::Ord => FCond::Uno,
        FCond::Ueq => FCond::One,
        FCond::Ugt => FCond::Ole,
        FCond::Uge => FCond::Olt,
        FCond::Ult => FCond::Oge,
        FCond::Ule => FCond::Ogt,
        FCond::Une => FCond::Oeq,
        FCond::Uno => FCond::Ord,
    }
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
        Value::Entry(Var::Register(r)) => format!("it reads {} of its caller", register_name(r)),
        Value::Entry(Var::Slot(_)) => "it reads a word of its frame nothing wrote".to_owned(),
        _ => "a value without a meaning".to_owned(),
    }
}

/// The header's word for one of the Allegrex's instructions that the lift has by a name of its own;
/// nothing for one that stands for itself.
fn allegrex_word(name: &str) -> Option<&'static str> {
    match name {
        "llvm.fshr.i32" => Some("ROTR"),
        "llvm.bswap.i32" => Some("SWAP"),
        "llvm.bitreverse.i32" => Some("REVERSE"),
        name if name.starts_with(ra_asm_lift::state::ALLEGREX_WORD) => Some(""),
        _ => None,
    }
}

/// The header's word for an instruction on the system registers or the caches, with the numbers in
/// it. The returns of an exception's handler have none.
fn system_word(word: u32) -> Option<(&'static str, Vec<u32>)> {
    let (rs, rd) = (word >> 21 & 31, word >> 11 & 31);
    Some(match (word >> 26, rs, word & 63) {
        (0, _, 13) => ("BREAK", vec![word >> 6 & 0xf_ffff]),
        (0, _, 15) => ("SYNC", vec![]),
        (16, 0, _) => ("MFC0", vec![rd]),
        (16, 2, _) => ("CFC0", vec![rd]),
        (16, 4, _) => ("MTC0", vec![rd]),
        (16, 6, _) => ("CTC0", vec![rd]),
        (28, 0, 0) => ("HALT", vec![]),
        (28, 0, 0x24) => ("MFIC", vec![rd]),
        (28, 0, 0x26) => ("MTIC", vec![rd]),
        (28, 0, 0x3d) => ("MFDR", vec![rd]),
        (28, 4, 0x3d) => ("MTDR", vec![rd]),
        (47, ..) => ("CACHE", vec![word >> 16 & 31]),
        _ => return None,
    })
}

/// Whether an instruction matters though nothing reads what it gives.
fn acts(inst: &Inst) -> bool {
    let looks = matches!(inst, Inst::Call { callee: Callee::Direct(name), .. }
        if matches!(name.as_str(), "K0" | "K1" | "GP" | "PAIR" | "RETURNS_TO" | "ANY" | "ANYF" | "ROTR" | "FSHR" | "SWAP" | "REVERSE" | "CLZ" | "ABS" | "NEG" | "SQRT" | "ROUND" | "TRUNC" | "CEIL" | "FLOOR" | "CVT"));
    inst.has_side_effects() && !looks
}

/// Drops what nothing reads.
fn clean(function: &mut Function) {
    let mut defined: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
    let mut live: Vec<ValueId> = Vec::new();
    for block in &function.blocks {
        for i in &block.instrs {
            if acts(&i.inst) {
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
        block.instrs.retain(|i| acts(&i.inst) || i.result.is_some_and(|v| kept.contains(&v)));
    }
}

/// `module` with each of its functions in one piece. The analysis starts a function wherever a
/// jump table or a call that comes back twice goes on, where the table's words are addresses of
/// the other mirror or the call is one of its own: those pieces go back into the function they
/// are of. The compiler of the PSP's modules puts blocks past a function's return, so that what
/// follows one there is a function only if something calls it.
fn whole(abi: Abi, module: &Module, ours: impl Fn(u64) -> bool, named: impl Fn(u64) -> bool, words: Words) -> Module {
    let returns = |at: u64| !abi.allegrex && words(at) == Some(0x03e0_0008);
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
        if returns(at - 8) {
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
            || f.address.is_some_and(|at| returns(canonical(at) - 8))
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

/// What `work` makes of each, a few at a time and in their order.
fn side_by_side<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 4).clamp(1, 6).min(items.len().div_ceil(16));
    let run = || {
        let mut out = Vec::new();
        loop {
            let from = next.fetch_add(8, std::sync::atomic::Ordering::Relaxed);
            for n in from..(from + 8).min(items.len()) {
                out.push((n, work(&items[n])));
            }
            if from + 8 >= items.len() {
                return out;
            }
        }
    };
    if threads < 2 {
        return run().into_iter().map(|(_, made)| made).collect();
    }
    let mut all: Vec<(usize, R)> = std::thread::scope(|scope| {
        // A function's blocks may go deep.
        let start = |_| std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(scope, run).expect("a thread starts");
        let all: Vec<_> = (0..threads).map(start).collect();
        all.into_iter().flat_map(|one| one.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    });
    all.sort_unstable_by_key(|&(n, _)| n);
    all.into_iter().map(|(_, made)| made).collect()
}

/// The functions `module` has at the addresses `ours`, each as a function of C or with why it is
/// kept as it is. `twice` are those a call of which comes back twice; `gp` is what the program's
/// start gives that register for good, when it does.
/// Whether a function has an instruction the lift of the VR4300 leaves out, as the port's machine has
/// nothing for it to do: `cache`, the TLB's and `eret`. C of the function would lose it.
fn silent(f: &Function, words: Words) -> bool {
    // Nothing in the function has the address of such an instruction, so all its extent is read.
    let ours: BTreeSet<u64> = f.blocks.iter().flat_map(|b| b.instrs.iter().filter_map(|i| i.address).chain(b.address)).collect();
    let (Some(&first), Some(&last)) = (ours.first(), ours.last()) else { return false };
    (first..=last + 8).step_by(4).map_while(words).any(|w| w >> 26 == 47 || w >> 25 == 0x21)
}

pub(crate) fn functions(
    bios: &crate::kernel_c::Bios,
    module: &Module,
    ours: impl Fn(u64) -> bool,
    twice: &HashSet<u64>,
    words: Words,
) -> (Vec<Real>, HashMap<String, Signature>) {
    let (abi, gp) = (bios.abi, bios.gp());
    let ours: Vec<&Function> = module.functions.iter().filter(|f| f.address.is_some_and(&ours)).collect();
    let index = Names::new(ours.iter().map(|f| f.name.clone()).collect());
    let names = &index.all;
    let mut signatures: HashMap<String, Signature> = ours
        .iter()
        .map(|f| {
            let kept = f.address.is_some_and(|at| twice.contains(&at)).then(|| "setjmp".to_owned());
            let at = f.address.unwrap_or(0);
            (f.name.clone(), Signature { kept, at, exported: bios.exports.contains(&(at & 0x1fff_ffff)), ..Signature::default() })
        })
        .collect();
    for f in &ours {
        if let Some((table, number)) = f.address.and_then(|at| bios_stub(at, words)) {
            signatures.get_mut(&f.name).expect("every function has a signature").calls_bios(table, number);
        } else if let Some(takes) =
            f.address.and_then(|at| bios.stubs.get(&(at & 0x1fff_ffff)).copied().or(imports(at, words).then_some(None)))
        {
            // What it calls is another module's, which may give something.
            let signature = signatures.get_mut(&f.name).expect("every function has a signature");
            signature.kept = Some("it calls another module".to_owned());
            if let Some(params) = takes {
                (signature.known, signature.returns) = (true, true);
                (signature.params, signature.floats) = params;
            }
        }
    }
    for f in &ours {
        let entry = signatures.get_mut(&f.name).expect("every function has a signature");
        if entry.kept.is_none() && jumps_inside(f, words) {
            entry.kept = Some("it computes a jump into itself".to_owned());
        }
        if entry.kept.is_none() && abi == O64 && silent(f, words) {
            entry.kept = Some("it works on the caches or the TLB".to_owned());
        }
    }
    // What each function came to the last time, and the functions it asked about: it comes to the
    // same as long as what is known of those stays.
    let mut results: HashMap<&str, (Result<Real, String>, HashSet<String>)> = HashMap::new();
    for _ in 0..80 {
        // A result that is missing may be found a round later: it counts once nothing else moves.
        let mut waits: Vec<(String, Option<String>)> = Vec::new();
        let mut next = signatures.clone();
        let missing: Vec<&Function> =
            ours.iter().copied().filter(|f| signatures[&f.name].kept.is_none() && !results.contains_key(f.name.as_str())).collect();
        let came = side_by_side(&missing, |f| {
            let mut facts = Facts { memory: volatile_locals(f, words), asked: [f.name.clone()].into(), ..Facts::default() };
            let mut result = Err("it never settles".to_owned());
            for _ in 0..200 {
                result = match once(abi, f, &index, &signatures, words, gp, &mut facts) {
                    Ok(None) => continue,
                    Ok(Some(real)) if goes_round(&real.function, words) => Err("it goes on in another function".to_owned()),
                    Ok(Some(real)) => Ok(real),
                    Err(why) => Err(why),
                };
                break;
            }
            (result, facts.asked)
        });
        results.extend(missing.iter().map(|f| f.name.as_str()).zip(came));
        for f in &ours {
            if signatures[&f.name].kept.is_some() {
                results.remove(f.name.as_str());
                continue;
            }
            let (result, _) = &results[f.name.as_str()];
            let entry = next.get_mut(&f.name).expect("every function has a signature");
            match result {
                Ok(real) => {
                    // Those it names, once it is known to take any number.
                    entry.params = if real.variadic { real.params } else { entry.params.max(real.params) };
                    entry.floats = entry.floats.max(real.floats);
                    entry.returns |= real.returns;
                    entry.long |= real.long;
                    entry.variadic |= real.variadic;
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
                        // Its result is more than a word.
                        if abi.allegrex
                            && let Some(callee) = callee.and_then(|n| names.get(n))
                            && let Some(other) = next.get_mut(callee)
                        {
                            if register == Some(usize::from(V1)) && !signatures[callee].long {
                                other.long = true;
                                continue;
                            }
                            if register == Some(usize::from(F0)) && !signatures[callee].float {
                                other.float = true;
                                continue;
                            }
                        }
                        let entry = next.get_mut(&f.name).expect("every function has a signature");
                        entry.kept = Some(format!("it reads {} after a call", register_name(register.unwrap_or(0) as u8)));
                        if let Some(callee) = callee.and_then(|n| names.get(n))
                            && let Some(other) = next.get_mut(callee)
                            && other.kept.is_none()
                            && register != Some(usize::from(V0))
                        {
                            let more = if register == Some(usize::from(V1)) { "it gives v1 too" } else { "it gives more than v0" };
                            other.kept = Some(more.to_owned());
                        }
                    } else {
                        entry.kept = Some(why.clone());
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
        if next == signatures {
            break;
        }
        results.retain(|_, (_, asked)| asked.iter().all(|name| next[name] == signatures[name]));
        signatures = next;
    }
    let mut made: Vec<Real> = ours.iter().filter_map(|f| results.remove(f.name.as_str())?.0.ok()).collect();
    made.retain(|real| signatures[&real.function.name].kept.is_none());
    // A parameter only another function's later round asked for.
    for real in &mut made {
        let signature = &signatures[&real.function.name];
        // Nor what it gave as long as another's result was not known.
        if real.function.ty.ret == Type::Void && signature.returns && !signature.float && !signature.long {
            real.function.ty.ret = Type::I32;
            for block in &mut real.function.blocks {
                if let Terminator::Ret(value) = &mut block.terminator {
                    *value = Some((Type::I32, Operand::Int(0)));
                }
            }
        }
        if !signature.variadic {
            for n in real.params..signature.params {
                let v = real.function.new_value("unused", Type::I32);
                real.function.params.insert(n, v);
            }
            for _ in real.floats..signature.floats {
                let v = real.function.new_value("unused", Type::Float);
                real.function.params.push(v);
            }
            real.function.ty = FnType::new(real.function.ty.ret.clone(), parameters(signature.params, signature.floats));
        }
    }
    (made, signatures)
}

/// What the sources are written with.
pub(crate) const HEADER: &str = include_str!("real.h");
const PSP_HEADER: &str = include_str!("psp.h");
const N64_HEADER: &str = include_str!("n64.h");

/// The files of the C of a PSP module, loaded with its own words. `takes` says how many arguments
/// the functions of other modules take, by name, as far as it is known.
pub(crate) fn module_sources(image: &ra_asm_pe::Image, takes: &HashMap<String, (usize, usize)>) -> anyhow::Result<Vec<(String, String)>> {
    let bios = crate::kernel_c::Bios::of_module(image, takes);
    Ok(sources(&module_lifted(image, &bios)?, &bios))
}

fn module_lifted(image: &ra_asm_pe::Image, bios: &crate::kernel_c::Bios) -> anyhow::Result<Module> {
    let options = ra_asm_lift::LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
    let mut whole = ra_asm_lift::Whole::lift_rom_with(image, &[], &[], options, ra_asm_lift::RaiseLevel::Machine)?;
    crate::kernel_c::plain(&mut whole.lifted.module, |at| bios.source(at).is_some());
    Ok(whole.lifted.module)
}

/// How many arguments the functions of a PSP module take, by their addresses, which is not known of
/// one that is no C or takes any number: what [`module_sources`] would have as their prototypes.
pub(crate) fn module_arguments(
    image: &ra_asm_pe::Image,
    takes: &HashMap<String, (usize, usize)>,
) -> anyhow::Result<HashMap<u64, Option<(usize, usize)>>> {
    let bios = crate::kernel_c::Bios::of_module(image, takes);
    let module = module_lifted(image, &bios)?;
    let words = |at: u64| bios.word(at);
    let ours = |at: u64| bios.source(at).is_some();
    let module = whole(bios.abi, &module, ours, |at| bios.name(at).is_some(), &words);
    let (_, signatures) = functions(&bios, &module, ours, &HashSet::new(), &words);
    let says = |f: &Function| {
        let signature = signatures.get(&f.name)?;
        let known = (signature.kept.is_none() || signature.known) && !signature.variadic;
        Some((f.address?, known.then_some((signature.params, signature.floats))))
    };
    Ok(module.functions.iter().filter_map(says).collect())
}

/// Writes the C of `image`, a BIOS or a program a console loads, into `out`: ordinary functions
/// for the console's own compiler. `entries` are functions a run found that nothing names.
pub(crate) fn decompile(image: &ra_asm_pe::Image, out: &std::path::Path, entries: &[u64]) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let program = image.psx.is_some() || image.n64.is_some();
    let bios = if program { crate::kernel_c::Bios::of_program(image) } else { crate::kernel_c::Bios::of(image)? };
    let options = ra_asm_lift::LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
    // Each function the cartridge's ELF names is one of its own, though only a jump reaches it.
    let named = image.symbols.iter().filter(|s| image.n64.is_some() && s.va % 4 == 0 && image.is_code(s.va)).map(|s| s.va);
    let entries: Vec<u64> = entries.iter().copied().chain(named).collect();
    let mut whole = ra_asm_lift::Whole::lift_rom_with(image, &entries, &[], options, ra_asm_lift::RaiseLevel::Machine)?;
    if image.big_endian() {
        crate::kernel_c::in_its_order(&mut whole.lifted.module, |at| bios.source(at).is_some());
    }
    crate::kernel_c::plain(&mut whole.lifted.module, |at| bios.source(at).is_some());
    std::fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    // The program itself, which a disc has among its files: the C is put back into a copy of it.
    if image.psx.is_some() {
        std::fs::write(out.join("program.exe"), image.file()).with_context(|| format!("cannot write into {}", out.display()))?;
    }
    if image.n64.is_some() {
        let mark = out.join(crate::n64_c::MARK);
        std::fs::write(&mark, "n64\n").with_context(|| format!("cannot write {}", mark.display()))?;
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
    let module = &whole(bios.abi, module, |at| source(at).is_some(), |at| bios.name(at).is_some(), &words);
    let (made, signatures) = functions(bios, module, |at| source(at).is_some(), &twice, &words);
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
        let ret = match signature {
            _ if signature.float => "float",
            _ if signature.long => "u64",
            _ if signature.returns || signature.kept.is_some() && !signature.known => "u32",
            _ => "void",
        };
        let mut params = match (signature.kept.is_some() && !signature.known, signature.params + signature.floats) {
            (true, _) => String::new(),
            (_, 0) => "void".to_owned(),
            _ => {
                let mut all = vec!["u32"; signature.params];
                all.resize(signature.params + signature.floats, "float");
                all.join(", ")
            }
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
    let header = match bios.abi {
        EABI => PSP_HEADER,
        O64 => N64_HEADER,
        _ => HEADER,
    };
    let mut out =
        vec![(bios.header().to_owned(), header.replace("/* prototypes */", prototypes.trim_end())), ("functions.txt".to_owned(), list)];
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
    ["U8(", "U16(", "U32(", "F32("].iter().any(|access| line.contains(access))
}

/// Whether a line of C writes memory or a device.
fn stores(line: &str) -> bool {
    let line = line.trim_start();
    ["U8(", "U16(", "U32(", "F32("].iter().any(|access| line.starts_with(access)) && line.contains(") = ")
}

/// Whether a loop reads, and always the same places: no name in an address is counted on in it.
fn polls(body: &[&str]) -> bool {
    let mut names = HashSet::new();
    for line in body {
        for access in ["U8(", "U16(", "U32(", "F32("] {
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
            !word.is_empty() && !matches!(word, "if" | "for" | "while" | "switch" | "return" | "U8" | "U16" | "U32" | "F32")
        })
}

/// The text with its singles as C has them, which are written by their bits.
fn decimals(text: &str) -> String {
    let mut parts = text.split("ra_f32(");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (bits, rest) = part.split_once(')').unwrap_or((part, ""));
        let value = u32::from_str_radix(bits.trim_start_matches("0x").trim_end_matches('u'), 16).map(f32::from_bits);
        match value {
            Ok(value) if value.is_finite() && value.is_sign_negative() => out.push_str(&format!("({value:?}f)")),
            Ok(value) if value.is_finite() => out.push_str(&format!("{value:?}f")),
            _ => out.push_str(&format!("FLOAT({bits})")),
        }
        out.push_str(rest);
    }
    out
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
            "RA_F32" => "F32",
            "ra_bitcast_u32_f32" => "FLOAT",
            "ra_bitcast_f32_u32" => "BITS",
            other => names.get(other).copied().unwrap_or(other),
        });
        word.clear();
        out.push(c);
    }
    let mut out = decimals(&out);
    // The entry's mark is the host's.
    let start = out.find(" RA_ENTER(").zip(out.find(");"));
    if let Some((start, end)) = start {
        out.replace_range(start..end + 2, "");
    }
    out
}
