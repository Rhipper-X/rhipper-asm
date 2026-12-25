//! The replayer: one recorded activation run again, alone, at a level that takes a state.
//!
//! A vector is loaded into a machine of its own: the registers of its entry into a fresh
//! `%State`, the bytes of its `memory in` at their addresses. The one function then runs in the
//! interpreter, and every call it makes comes to a host that answers from the record, in order:
//! the registers the callee changed go into the state, the bytes it wrote into the memory, and
//! the callee itself never runs. A call of another callee than the record's next, or with other
//! arguments, is a difference and ends the replay. A callee the record does not hold at all,
//! which a raise that outlines can introduce, is a function of the module and is run, its own
//! calls answered from the same record. At the end the way the function left, the registers and
//! the bytes it wrote are compared with the vector's.
//!
//! A replay also says which blocks of the function it ran ([`Replayer::replayed`]), and a
//! report over a program's vectors ([`Replayer::report`]) what the vectors of each function that
//! replayed equal ran of it, the blocks none of them ran named: forty vectors through one path
//! are one test, and the ledger keeps it as one.
//!
//! The memory is the replay's own ([`Region::owned`]): the image at its base, the pages the
//! vector names, and a range the vector does not touch for the state, the frames and the
//! globals of the interpreter. No address of the recorded run has to be free in this process.
//!
//! What a replay does not decide:
//! - a pointer argument into the state is the interpreter's and is not compared; one into the
//!   frames or the globals is a difference of its own, since a vector holds no answer written
//!   through it (`ra_cpuid`, the `ra_f80_*` of the exact x87 unit);
//! - a global the lift added without an address of the image (the x87 stack, `ra_mxcsr`, the
//!   `ra_gp` of a `PlayStation` program) lies where the vector has it at the machine level, whose
//!   module is the one the run laid out ([`crate::record::GLOBALS`]), and at the promoted level
//!   when the replayer is told where the run laid them out ([`Replayer::with_recorded`]);
//!   without that it lies elsewhere, so a function that touches one differs there. The ABI level
//!   keeps its own elsewhere but for the registers a MIPS lift keeps in a global, and told where
//!   the run laid them out it reads a lifted callee's float off the recorded x87 stack and leaves
//!   that stack out of what it compares;
//! - a vector that left by a stop does not say whether its last call stopped or returned: an
//!   exit is always the call's, a trap is read both ways and replays when one way does;
//! - the promoted level passes no flag across a call or a return, so the flags of the exit are
//!   compared at the machine level only, and at the promoted level the registers of a function
//!   that trapped by itself, or in a call that does not see the state (a BIOS function on its
//!   arguments), are not compared: it holds them in values, not in the state.
//!
//! At the ABI level ([`Replayer::with_signatures`]) a function has no state: it takes arguments
//! and returns a value. The vector is read through the function's signature (see
//! [`crate::signature`]): the entry gives the arguments, and the comparison keeps to what the
//! signature says outlives the activation, which is the result at the width its type keeps, the
//! stack pointer the function leaves, the registers it keeps for its caller, and the memory
//! outside its frame, where a word that held an import's address in the record and holds the
//! replay's own symbol of that import (a standalone lift reads it in place of the slot) is the
//! same. A call is answered by the callee's signature in the same way, its result out of the
//! registers the record holds. What this level does not decide beside the above:
//! - the record was made over a state, where a callee reads its arguments itself, so a call of a
//!   lifted function or an import is compared by its callee and its place in the order alone; a
//!   call through a pointer is compared by the address called;
//! - the stack pointer a `PlayStation` BIOS call takes past its registers is the replay's frame,
//!   so it is not compared, nor the arguments the call reads above it;
//! - the frame is the replay's own, elsewhere than the recorded one, so what a callee wrote into
//!   the function's frame through a pointer it was handed is not seen by the function;
//! - what an x86 callee that is no lifted function popped, and the float an x86 import left on
//!   the x87 stack, are in no register of a vector: a function that needs one differs.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use anyhow::{Result, anyhow, bail};
use ra_asm_ir::interp::memory::Access;
use ra_asm_ir::interp::{Host, Memory, Observer, Region, Stop, Value, Vm, mask};
use ra_asm_ir::{BlockId, Const, Declaration, FnType, Module, Type};
use ra_asm_lift::data::DeviceCall;
use ra_asm_lift::port::SHARED_GLOBALS;
use ra_asm_lift::raise::abi::{Kind, Signature};
use ra_asm_lift::raise::prototypes::psx_bios_calls;
use ra_asm_lift::state::{X87_STACK, X87_TMP, X87_TOP};
use ra_asm_lift::{Lifted, RaiseLevel, import_of_wrapper};
use ra_asm_pe::Image;

use crate::ledger::Tested;
use crate::record::{GLOBALS, RETURN, Shape, left, runs};
use crate::signature::Convention;
use crate::vector::{Call, Left, Register, Vector};

/// The instructions a replay of one vector runs at most: a module that differs may never return.
pub const LIMIT: u64 = 100_000_000;

/// What the name of a function's body ends with in the replayed module. A name is one word, so
/// no function of the module has such a name already.
const BODY: &str = " body";

const PAGE: u64 = 0x1000;

/// The bytes of the frames a replay has: one function runs, and the callees it is not answered.
const FRAMES: u64 = 1 << 20;

/// The lowest address the replay's own range starts at, and the boundary it starts on.
const LOWEST: u64 = 0x0100_0000;
const GRAIN: u64 = 0x1_0000;

/// The callees the record does not hold that run one inside the other at most.
const RUNS: usize = 32;

/// The fault that ends a replay at a call that differs.
const DIFFERS: &str = "the replay differs from its record";

/// The runtime's call through a pointer at the levels that take a state, with the state and the
/// address called.
const RA_CALL: &str = "ra_call";

/// What the ABI level asks the runtime after an x86 call through a pointer: the bytes the callee
/// popped beyond its return address.
const POPS_OF: &str = "ra_pops_of";

/// What the name of an address starts with that the record called through and that is no lifted
/// function's: the replay names it, so a call of it comes to the host. No name of the module has
/// a space.
const NATIVE: &str = "ra_call at ";

/// Where an x86 import leaves a float, as a line names it.
const ST0: &str = "st0";

/// One way a replay differs from its vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Difference {
    /// The module has no function of the vector's name in the shape of the replayed level: over
    /// a state, or with a signature.
    Function,
    /// The function takes another number of parameters than its signature gives arguments.
    Parameters { signature: usize, function: usize },
    /// The record does not hold `register`, which the call's answer lies in at the ABI level.
    Unanswered { index: usize, callee: String, register: String },
    /// The function called `replayed` where the record's call `index` (from one) is of
    /// `recorded`, or where the record has no call left.
    Call { index: usize, recorded: Option<String>, replayed: String },
    /// The call was made with other arguments than the record's.
    Arguments { index: usize, callee: String, recorded: Vec<u64>, replayed: Vec<u64> },
    /// The call's argument `argument` (from one) points into the interpreter's frames or
    /// globals, where the vector holds no answer.
    Pointer { index: usize, callee: String, argument: usize },
    /// The record answers the call in a register the state does not have.
    Answer { index: usize, callee: String, register: String },
    /// The function ended without making the record's call `index`.
    Unasked { index: usize, callee: String },
    /// The function left another way.
    Left { recorded: Left, replayed: Left },
    /// A register of the exit holds another value.
    Register { name: String, recorded: u128, replayed: u128 },
    /// The function wrote other bytes: the first address that differs, with the byte of each
    /// side (none where that side wrote nothing), and how many addresses differ.
    Memory { address: u64, recorded: Option<u8>, replayed: Option<u8>, bytes: usize },
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let byte = |byte: Option<u8>| byte.map_or_else(|| "nothing".to_owned(), |byte| format!("{byte:02x}"));
        match self {
            Self::Function => f.write_str("the module has no function of this name in the shape of the replayed level"),
            Self::Parameters { signature, function } => {
                write!(f, "the function takes {function} parameters where its signature gives {signature} arguments")
            }
            Self::Unanswered { index, callee, register } => {
                write!(f, "call {index} of {callee}: the record does not hold {register}, which the answer lies in")
            }
            Self::Call { index, recorded: Some(recorded), replayed } => {
                write!(f, "call {index}: {replayed} is called where the record calls {recorded}")
            }
            Self::Call { index, recorded: None, replayed } => write!(f, "call {index}: {replayed} is called after the record's last call"),
            Self::Arguments { index, callee, recorded, replayed } => {
                write!(f, "call {index} of {callee}: recorded with ({}), replayed with ({})", values(recorded), values(replayed))
            }
            Self::Pointer { index, callee, argument } => {
                write!(
                    f,
                    "call {index} of {callee}: argument {argument} points into the interpreter's own memory, where a vector holds no answer"
                )
            }
            Self::Answer { index, callee, register } => {
                write!(f, "call {index} of {callee}: the record answers in {register}, which is no register of the state")
            }
            Self::Unasked { index, callee } => write!(f, "call {index} of {callee} is never made"),
            Self::Left { recorded, replayed } => write!(f, "left: recorded {}, replayed {}", describe(recorded), describe(replayed)),
            Self::Register { name, recorded, replayed } => write!(f, "register {name}: recorded {recorded:#x}, replayed {replayed:#x}"),
            Self::Memory { address, recorded, replayed, bytes } => {
                write!(f, "memory at {address:#x}: recorded {}, replayed {} (the first of {bytes} bytes)", byte(*recorded), byte(*replayed))
            }
        }
    }
}

/// The arguments of a call, as a line says them.
fn values(values: &[u64]) -> String {
    values.iter().map(|value| format!("{value:#x}")).collect::<Vec<_>>().join(", ")
}

/// The way an activation ended, as a line says it.
fn describe(left: &Left) -> String {
    match left {
        Left::Return => "a return".to_owned(),
        Left::Exit(code) => format!("an exit with {code:#x}"),
        Left::Trap { address, reason } if reason.is_empty() => format!("a trap at {address:#x}"),
        Left::Trap { address, reason } => format!("a trap at {address:#x} ({reason})"),
        Left::Exception { code, address } => format!("the exception {code:#x} at {address:#x}"),
    }
}

/// Whether two activations ended the same way. A trap is the address it stopped at: its reason
/// is the interpreter's wording.
fn same_left(recorded: &Left, replayed: &Left) -> bool {
    match (recorded, replayed) {
        (Left::Trap { address: a, .. }, Left::Trap { address: b, .. }) => a == b,
        _ => recorded == replayed,
    }
}

/// A vector that did not replay: its function, its number among the vectors of that function
/// (from one) and what differs. It prints one line a difference, each naming all three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub function: String,
    pub vector: usize,
    pub differences: Vec<Difference>,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (n, difference) in self.differences.iter().enumerate() {
            if n > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{} vector {}: {difference}", self.function, self.vector)?;
        }
        Ok(())
    }
}

/// One replay of a vector: what differs, and the blocks of the function the replay ran, by name.
/// The blocks are those of the function's own activations, not of a callee the replay ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Replayed {
    pub differences: Vec<Difference>,
    pub blocks: BTreeSet<String>,
}

impl Replayed {
    /// A replay that ended on `difference` before the function ran.
    fn differs(difference: Difference) -> Self {
        Self { differences: vec![difference], blocks: BTreeSet::new() }
    }
}

/// What the vectors of one function that replayed equal ran of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Covered {
    pub function: String,
    pub tested: Tested,
}

/// What the replays of a program's vectors showed: the vectors that differ, and what the vectors
/// that replayed equal ran of their functions, by the address of the function.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub failures: Vec<Failure>,
    pub covered: BTreeMap<u64, Covered>,
}

/// The observer of one replay: the blocks the activations of the replayed function run.
struct Blocks {
    /// The name of the function's body.
    body: String,
    /// For each call open, whether it is an activation of the function.
    open: Vec<bool>,
    ran: Rc<RefCell<BTreeSet<BlockId>>>,
}

impl Observer for Blocks {
    fn enter(&mut self, function: &str, _depth: usize) {
        self.open.push(function == self.body);
    }

    fn leave(&mut self, _function: &str, _depth: usize) {
        self.open.pop();
    }

    fn block(&mut self, block: BlockId) {
        if self.open.last() == Some(&true) {
            self.ran.borrow_mut().insert(block);
        }
    }
}

/// What runs the replayed function in place of its call ([`Replayer::replayed_by`]): given the
/// machine of the vector, the host that answers its calls from the record, the name of the
/// function's body in the replayed module, the function's name as the vector has it and the
/// arguments of its entry, it gives what the function returned or how it stopped.
pub type Runner<'r> = dyn Fn(&mut Vm<'_>, &mut dyn Host, &str, &str, Vec<Value>) -> Result<Value, Stop> + 'r;

/// A module made ready to replay vectors: every function's body is set apart under a name of
/// its own, so a call of the function, the recursive one included, comes to the replay's host.
pub struct Replayer<'a> {
    image: &'a Image,
    module: Module,
    shape: Shape,
    /// The functions of the module, by the names their callers know.
    bodies: HashSet<String>,
    /// Whether the level keeps the flags in the state across a call and a return.
    flags: bool,
    standalone: bool,
    /// The bytes the functions' addresses and the globals without one take.
    statics: u64,
    /// The address bits of the image: a 32-bit function keeps its addresses in a dword.
    bits: u32,
    /// What the ABI level reads a vector through; none at the levels that take a state.
    abi: Option<Abi>,
    /// The pages the globals without an address of the image take where the vector has them;
    /// none at a level whose module is not the one the recorded run laid out.
    globals: Option<(u64, u64)>,
    /// The instructions a replay of one vector runs at most; zero for no limit.
    pub limit: u64,
}

/// What a replayer of the ABI level knows beside the module.
struct Abi {
    convention: Convention,
    signatures: HashMap<String, Signature>,
    /// The lifted functions by the names a call reaches them under, their own and the one of
    /// the universal entry an x86 pointer names, each with its address in the image and its own
    /// name.
    lifted: HashMap<String, (u64, String)>,
    /// Where a vector has the x87 stack, when the replayer was told how the recorded run laid
    /// out its globals ([`Replayer::with_recorded`]).
    x87: Option<X87>,
}

/// Where the recorded run laid out the globals the lift added without an address of the image,
/// each by its name, at the addresses a vector has them from [`GLOBALS`]: where the promoted
/// level, whose module is not the one the run laid out, places them, and what the ABI level,
/// which lays its own out elsewhere, reads the record's bytes of them by.
#[derive(Debug, Clone, Default)]
pub struct Laid {
    globals: HashMap<String, (u64, u64)>,
}

impl Laid {
    /// The layout of the globals of `machine`, the lift the recorded run ran over `image`.
    pub fn of(image: &Image, machine: &Lifted) -> Result<Self> {
        Ok(Self { globals: laid_out(&machine.module, image)? })
    }

    /// Gives the globals of `module` the recorded run laid out the addresses a vector has them
    /// at, and the pages they take from [`GLOBALS`]; none when `module` has none of them. A
    /// global the raise added stays where the replay lays it out, and so does one `keep` refuses.
    fn place(&self, module: &mut Module, keep: impl Fn(&str) -> bool) -> Option<(u64, u64)> {
        let mut end = None;
        for g in module.globals.iter_mut().filter(|g| g.address.is_none() && keep(&g.name)) {
            let Some(&(address, last)) = self.globals.get(&g.name) else { continue };
            g.address = Some(address);
            end = end.max(Some(last));
        }
        end.map(|end| (GLOBALS, end.div_ceil(PAGE) * PAGE))
    }
}

/// Where a vector has the x87 stack, its top and the exact unit's scratch slots: the machine
/// level hands a float between functions on them, the ABI level in a value.
#[derive(Debug, Clone, Copy)]
struct X87 {
    stack: (u64, u64),
    top: (u64, u64),
    scratch: Option<(u64, u64)>,
}

impl X87 {
    /// Whether `address` is a byte of the stack, its top or the scratch slots.
    fn holds(&self, address: u64) -> bool {
        [Some(self.stack), Some(self.top), self.scratch].into_iter().flatten().any(|(start, end)| (start..end).contains(&address))
    }

    /// `st(0)` as `memory` holds it, at the type `ty` a call takes it at: none for a stack of
    /// the exact unit, whose slots are no doubles, or when the bytes are not in `memory`.
    fn st0(&self, memory: &mut Memory, ty: &Type) -> Option<Value> {
        if self.stack.1 - self.stack.0 != 8 * 8 {
            return None;
        }
        let top = memory.read_u64(self.top.0).ok()? & 7;
        let value = f64::from_bits(memory.read_u64(self.stack.0 + 8 * top).ok()?);
        match ty {
            Type::Float => Some(Value::F32(value as f32)),
            Type::Double => Some(Value::F64(value)),
            _ => None,
        }
    }
}

/// What a call of the ABI level reached.
enum Called<'a> {
    /// A lifted function, by its address in the image and its name.
    Lifted { address: u64, function: &'a str },
    /// An address the record called through that is no lifted function's.
    Native(u64),
    /// An import, a function of the runtime, or a function the raise added.
    Other,
}

impl Abi {
    fn called(&self, name: &str) -> Called<'_> {
        if let Some((address, function)) = self.lifted.get(name) {
            return Called::Lifted { address: *address, function: function.as_str() };
        }
        match name.strip_prefix(NATIVE).and_then(|hex| u64::from_str_radix(hex, 16).ok()) {
            Some(address) => Called::Native(address),
            None => Called::Other,
        }
    }
}

impl Called<'_> {
    /// Whether the record's `call` is this call, made as `name`. The record's level called an
    /// import through its wrapper and a pointer through the runtime.
    fn is(&self, call: &Call, name: &str) -> bool {
        let through = |address: u64| call.callee == RA_CALL && call.args.len() == 2 && call.args[1] == address;
        match self {
            Self::Lifted { address, function } => call.callee == *function || through(*address),
            Self::Native(address) => through(*address),
            Self::Other => call.callee == name || import_of_wrapper(&call.callee) == Some(name),
        }
    }
}

/// The addresses `vector` called through a pointer.
fn targets(vector: &Vector) -> impl Iterator<Item = u64> + '_ {
    vector.calls.iter().filter(|call| call.callee == RA_CALL && call.args.len() == 2).map(|call| call.args[1])
}

/// The argument of the runtime function `callee` (from zero) that is its caller's stack pointer:
/// a `PlayStation` BIOS call's past its registers, where it reads the arguments past `a3`.
fn stack_argument(callee: &str) -> Option<usize> {
    let name = callee.strip_prefix("ra_bios_")?;
    let call = psx_bios_calls().into_iter().find(|call| call.name == name)?;
    (call.params > call.registers()).then_some(usize::from(call.registers()))
}

/// The ranges of a replay's machine that are not the program's.
struct Ranges {
    /// The state a function of the machine or the promoted level runs over.
    state: (u64, u64),
    /// The interpreter's own memory: the globals, the frames and the state.
    own: (u64, u64),
}

/// A stop while the machine of a vector is made, as an error.
fn setup(vector: &Vector, stop: Stop) -> anyhow::Error {
    match stop {
        Stop::Fault(message) => anyhow!("{}: {message}", vector.function),
        other => anyhow!("{}: {other:?}", vector.function),
    }
}

impl<'a> Replayer<'a> {
    /// A replayer of `lifted`, raised to `level`: the machine or the promoted level, whose
    /// functions take the state a vector is loaded into.
    pub fn new(image: &'a Image, lifted: &Lifted, level: RaiseLevel) -> Result<Self> {
        if level == RaiseLevel::Abi {
            bail!("a vector replays at the ABI level through the signatures of its functions: the level has no state to load it into");
        }
        let machine = level == RaiseLevel::Machine;
        let mut replayer = Self::over(image, lifted, machine)?;
        if machine {
            replayer.globals = Some(relocate(&mut replayer.module, &lifted.module, image)?);
        }
        Ok(replayer)
    }

    /// A replayer of `lifted`, raised to the ABI level, whose functions take the arguments
    /// their `signatures` say: what the raise returned, under the names the functions have now.
    pub fn with_signatures(image: &'a Image, lifted: &Lifted, signatures: &HashMap<String, Signature>) -> Result<Self> {
        let mut replayer = Self::over(image, lifted, false)?;
        let mut names = HashMap::with_capacity(2 * lifted.functions.len());
        for (address, name) in &lifted.functions {
            names.insert(name.clone(), (*address, name.clone()));
            let entry = ra_asm_lift::raise::stubs::stub_name(&ra_asm_lift::function_name(*address));
            names.insert(entry, (*address, name.clone()));
        }
        replayer.abi =
            Some(Abi { convention: Convention::new(lifted.isa, lifted.bits), signatures: signatures.clone(), lifted: names, x87: None });
        Ok(replayer)
    }

    /// The replayer told where the recorded run laid out the lift's globals (`laid`). At the
    /// promoted level they lie there, as at the machine level, so a function reads and writes
    /// them where the vector has them. At the ABI level a lifted x86 callee's float is answered
    /// out of the `st(0)` it left, and the bytes of the x87 stack, on which no function of this
    /// level hands a float, are not what outlives an activation; the registers a MIPS lift keeps in
    /// a global at every level (the R3000's `gp`, the GTE's, the N64's `cop0`) lie where the vector
    /// has them, as at the other levels. The machine level is as it was.
    #[must_use]
    pub fn with_recorded(mut self, laid: &Laid) -> Self {
        if let Some(abi) = &mut self.abi {
            let at = |name: &str| laid.globals.get(name).copied();
            abi.x87 = at(X87_STACK).zip(at(X87_TOP)).map(|(stack, top)| X87 { stack, top, scratch: at(X87_TMP) });
            if self.globals.is_none() {
                self.globals = laid.place(&mut self.module, |name| SHARED_GLOBALS.contains(&name));
            }
        } else if self.globals.is_none() {
            self.globals = laid.place(&mut self.module, |_| true);
        }
        self
    }

    /// The replayer of `lifted` at a level that keeps the flags across a call when `flags`.
    fn over(image: &'a Image, lifted: &Lifted, flags: bool) -> Result<Self> {
        if !lifted.module.frozen.is_empty() {
            bail!("the module holds frozen functions: it replays once the raise has thawed them");
        }
        let mut module = lifted.module.clone();
        let mut bodies = HashSet::with_capacity(module.functions.len());
        for f in &mut module.functions {
            // The name stays what a call, a table and a pointer mean; it is the host's now.
            module.declarations.push(Declaration { name: f.name.clone(), ty: f.ty.clone(), conv: f.conv, attrs: Vec::new() });
            bodies.insert(f.name.clone());
            f.name.push_str(BODY);
        }
        let statics = {
            let vm = Vm::new(&module, Memory::new());
            let layout = vm.layout();
            let globals: u64 = module
                .globals
                .iter()
                .filter(|g| g.address.is_none())
                .map(|g| layout.size(&g.ty) + u64::from(g.align).max(layout.align(&g.ty)).max(16))
                .sum();
            let symbols = 16 * (module.functions.len() + module.declarations.len()) as u64;
            (symbols + globals + PAGE).div_ceil(GRAIN) * GRAIN
        };
        Ok(Self {
            image,
            module,
            shape: Shape::of(lifted.isa, lifted.bits),
            bodies,
            flags,
            standalone: lifted.standalone,
            statics,
            bits: lifted.bits,
            abi: None,
            globals: None,
            limit: LIMIT,
        })
    }

    /// Replays `vector` and gives what differs; nothing when the function did what the vector
    /// holds. An error is a vector the machine could not be made for, not a difference.
    pub fn replay(&self, vector: &Vector) -> Result<Vec<Difference>> {
        Ok(self.replayed(vector)?.differences)
    }

    /// Replays `vector` and gives what differs with the blocks of the function the replay ran.
    pub fn replayed(&self, vector: &Vector) -> Result<Replayed> {
        self.replayed_through(vector, None)
    }

    /// Replays `vector` as [`Self::replayed`] does, the function run by `runner` in place of its
    /// call: another way to run the same function (its structured tree) is checked against the
    /// same record. The blocks are those the observer of a call sees, none when `runner` runs the
    /// blocks itself.
    pub fn replayed_by(&self, vector: &Vector, runner: &Runner<'_>) -> Result<Replayed> {
        self.replayed_through(vector, Some(runner))
    }

    fn replayed_through(&self, vector: &Vector, runner: Option<&Runner<'_>>) -> Result<Replayed> {
        let stopped = !matches!(vector.left, Left::Return) && !vector.calls.is_empty();
        let first = self.run(vector, stopped, runner)?;
        if first.differences.is_empty() || !stopped || matches!(vector.left, Left::Exit(_)) {
            return Ok(first);
        }
        // A trap may be the function's own, after its last call returned.
        let second = self.run(vector, false, runner)?;
        Ok(if second.differences.is_empty() { second } else { first })
    }

    /// Runs `vector` at a level over a state, its calls answered from its record, and gives what
    /// differs with the vector of the run itself: the entry it was given, the bytes it read before
    /// it or an answer wrote them, the record's calls it made, and the registers, the bytes and the
    /// way it left. None at the ABI level, or when the function did not run.
    pub(crate) fn rerun(&self, vector: &Vector) -> Result<(Replayed, Option<Vector>)> {
        self.execute(vector, false, true, None)
    }

    /// The names of the blocks of `function` as the replay runs it, in the order of the
    /// function, each once; none when the module has no function of that name.
    #[must_use]
    pub fn blocks(&self, function: &str) -> Option<Vec<&str>> {
        let f = self.module.function(&format!("{function}{BODY}"))?;
        let mut seen = HashSet::with_capacity(f.blocks.len());
        Some(f.blocks.iter().map(|block| block.name.as_str()).filter(|name| seen.insert(*name)).collect())
    }

    /// Replays every vector and gives the ones that differ, and what the vectors of each function
    /// that replayed equal ran of it: their count, the blocks of the function and the blocks none
    /// of them ran.
    pub fn report(&self, vectors: &[Vector]) -> Result<Report> {
        let mut numbers: HashMap<&str, usize> = HashMap::new();
        let mut equal: BTreeMap<u64, (&str, u32, BTreeSet<String>)> = BTreeMap::new();
        let mut report = Report::default();
        for vector in vectors {
            let count = numbers.entry(vector.function.as_str()).or_default();
            *count += 1;
            let replayed = self.replayed(vector)?;
            if !replayed.differences.is_empty() {
                report.failures.push(Failure { function: vector.function.clone(), vector: *count, differences: replayed.differences });
                continue;
            }
            let (_, vectors, ran) = equal.entry(vector.address).or_insert_with(|| (vector.function.as_str(), 0, BTreeSet::new()));
            *vectors += 1;
            ran.extend(replayed.blocks);
        }
        for (address, (function, vectors, ran)) in equal {
            let Some(blocks) = self.blocks(function) else { continue };
            let never = blocks.iter().filter(|name| !ran.contains(**name)).map(|name| (*name).to_owned()).collect();
            let tested = Tested { vectors, blocks: u32::try_from(blocks.len()).unwrap_or(u32::MAX), never };
            report.covered.insert(address, Covered { function: function.to_owned(), tested });
        }
        Ok(report)
    }

    /// One replay of `vector`, its last call read as the one that stopped when `stops`, the
    /// function run by `runner` when there is one.
    fn run(&self, vector: &Vector, stops: bool, runner: Option<&Runner<'_>>) -> Result<Replayed> {
        Ok(self.execute(vector, stops, false, runner)?.0)
    }

    /// One replay of `vector` as [`Self::run`] makes it, with the vector of the run itself when
    /// `made` and the level takes a state.
    fn execute(&self, vector: &Vector, stops: bool, made: bool, runner: Option<&Runner<'_>>) -> Result<(Replayed, Option<Vector>)> {
        let body = format!("{}{BODY}", vector.function);
        let Some(f) = self.module.function(&body) else { return Ok((Replayed::differs(Difference::Function), None)) };
        let over_state = f.ty.params == [Type::Ptr] && f.ty.ret == Type::Void;
        // The shape the level gives the function: a signature at the ABI level, the state below.
        let level = match &self.abi {
            None if over_state => None,
            None => return Ok((Replayed::differs(Difference::Function), None)),
            Some(abi) => match abi.signatures.get(&vector.function) {
                Some(signature) => Some((abi, signature)),
                None => return Ok((Replayed::differs(Difference::Function), None)),
            },
        };
        let fault = |stop: Stop| setup(vector, stop);
        let caller = match level {
            Some((abi, signature)) if signature.variadic => Some(abi.convention.entry_stack_pointer(vector)?),
            _ => None,
        };
        let (mut vm, ranges) = self.machine(vector, caller)?;
        let state = ranges.state.0;

        // The entry: the registers into the state, or the arguments the signature reads of them.
        let arguments = match level {
            None => {
                for (name, value) in &vector.entry {
                    let (offset, size) = self.place(vector, name)?;
                    vm.memory.write(state + offset as u64, &value.to_le_bytes()[..size]).map_err(fault)?;
                }
                vec![Value::Int(u128::from(state))]
            }
            Some((abi, signature)) => {
                let arguments = abi.convention.arguments(signature, vector)?;
                if arguments.len() != f.ty.params.len() {
                    let difference = Difference::Parameters { signature: arguments.len(), function: f.ty.params.len() };
                    return Ok((Replayed::differs(difference), None));
                }
                arguments
            }
        };

        let mut host = Answers {
            vector,
            shape: &self.shape,
            bodies: &self.bodies,
            abi: self.abi.as_ref(),
            held: vector.calls.iter().map(|call| call.callee.as_str()).collect(),
            stops,
            state: ranges.state,
            own: ranges.own,
            next: 0,
            running: 0,
            stopped: false,
            blind: false,
            popped: None,
            written: BTreeSet::new(),
            read: BTreeMap::new(),
            answer_writes: BTreeSet::new(),
            differences: Vec::new(),
        };
        let ran = Rc::new(RefCell::new(BTreeSet::new()));
        vm.observer = Some(Box::new(Blocks { body: body.clone(), open: Vec::new(), ran: Rc::clone(&ran) }));
        vm.memory.arm();
        let result = match runner {
            Some(runner) => runner(&mut vm, &mut host, &body, &vector.function, arguments),
            None => vm.call_named(&mut host, &body, arguments),
        };
        host.wrote(vm.memory.disarm());
        vm.observer = None;
        let blocks: BTreeSet<String> = {
            let ran = ran.borrow();
            f.blocks.iter().filter(|block| ran.contains(&block.id)).map(|block| block.name.clone()).collect()
        };
        if !host.differences.is_empty() {
            return Ok((Replayed { differences: host.differences, blocks }, None));
        }

        // The exit.
        let mut differences = Vec::new();
        if let Some(call) = vector.calls.get(host.next) {
            differences.push(Difference::Unasked { index: host.next + 1, callee: call.callee.clone() });
        }
        let replayed = if host.stopped { vector.left.clone() } else { left(&result) };
        if !same_left(&vector.left, &replayed) {
            differences.push(Difference::Left { recorded: vector.left.clone(), replayed: replayed.clone() });
        }
        let mut dead = None;
        match level {
            // A promoted function that stopped by itself, or in a call that does not see the
            // state, holds its registers in values still.
            None if self.flags || (host.stopped && !host.blind) || matches!(vector.left, Left::Return | Left::Exit(_)) => {
                let snapshot = vm.memory.read_vec(state, self.shape.size() as u64).map_err(fault)?;
                for (name, recorded) in &vector.exit {
                    if !self.flags && self.shape.is_flag(name) {
                        continue;
                    }
                    let (offset, size) = self.place(vector, name)?;
                    let replayed = number(&snapshot[offset..offset + size]);
                    if replayed != *recorded {
                        differences.push(Difference::Register { name: name.clone(), recorded: *recorded, replayed });
                    }
                }
            }
            None => {}
            Some((abi, signature)) => {
                if let (Left::Return, Ok(value)) = (&vector.left, &result) {
                    returned(&abi.convention, signature, &f.ty.ret, vector, value, &mut differences)?;
                }
                dead = Some(abi.convention.frame(signature, abi.convention.entry_stack_pointer(vector)?));
            }
        }
        // The frame died with the activation, and the ABI level keeps its own elsewhere; the
        // x87 stack carries the machine level's floats, which the ABI level holds in values.
        let x87 = self.abi.as_ref().and_then(|abi| abi.x87);
        let outlives =
            |address: &u64| !dead.is_some_and(|(start, end)| (start..end).contains(address)) && !x87.is_some_and(|x87| x87.holds(*address));
        let recorded: BTreeMap<u64, u8> = vector
            .memory_out
            .iter()
            .flat_map(|(start, bytes)| (*start..).zip(bytes.iter().copied()))
            .filter(|(address, _)| outlives(address))
            .collect();
        let mut written = BTreeMap::new();
        for &address in host.written.iter().filter(|address| outlives(address)) {
            written.insert(address, vm.memory.read_u8(address).map_err(fault)?);
        }
        let imports = if self.abi.is_some() { self.same_imports(vector, &vm, &recorded, &written) } else { BTreeSet::new() };
        let differing: BTreeSet<u64> = recorded
            .keys()
            .chain(written.keys())
            .copied()
            .filter(|address| !imports.contains(address) && recorded.get(address) != written.get(address))
            .collect();
        if let Some(&address) = differing.first() {
            differences.push(Difference::Memory {
                address,
                recorded: recorded.get(&address).copied(),
                replayed: written.get(&address).copied(),
                bytes: differing.len(),
            });
        }
        let own = if made && level.is_none() {
            let snapshot = vm.memory.read_vec(state, self.shape.size() as u64).map_err(fault)?;
            let mut out = BTreeMap::new();
            for &address in &host.written {
                out.insert(address, vm.memory.read_u8(address).map_err(fault)?);
            }
            Some(Vector {
                function: vector.function.clone(),
                address: vector.address,
                entry: vector.entry.clone(),
                memory_in: runs(&host.read),
                calls: vector.calls[..host.next.min(vector.calls.len())].to_vec(),
                exit: self.shape.registers(&snapshot),
                memory_out: runs(&out),
                left: replayed,
            })
        } else {
            None
        };
        Ok((Replayed { differences, blocks }, own))
    }

    /// The machine `vector` replays in, with the bytes of its `memory in` loaded: the image, the
    /// pages of the vector, and a range the vector does not touch for the interpreter. A variadic
    /// function of the ABI level entered with the stack pointer `caller` copies its caller's
    /// argument block above it whole, words the vector never read among them: the pages there
    /// are the program's too, zero but for the vector's bytes.
    fn machine(&self, vector: &Vector, caller: Option<u64>) -> Result<(Vm<'_>, Ranges)> {
        let fault = |stop: Stop| setup(vector, stop);
        let base = self.image.image_base();
        let mapped = self.image.mapped();
        let image = image_range(self.image);
        // The bytes of the vector there are the image's, or the globals'.
        let laid: Vec<(u64, u64)> = std::iter::once(image).chain(self.globals).collect();
        let mut taken = pages(vector, &laid);
        if let Some(sp) = caller {
            for page in (sp / PAGE..sp / PAGE + 2).map(|page| page * PAGE) {
                let overlaps = |&(start, end): &(u64, u64)| start < page + PAGE && page < end;
                if !taken.iter().chain(&laid).any(overlaps) {
                    taken.push((page, page + PAGE));
                }
            }
            taken.sort_unstable();
        }
        let mut memory = Memory::new();
        memory.add_region(Region::owned(base, image.1 - base, "image"));
        if let Some((start, end)) = self.globals {
            memory.add_region(Region::owned(start, end - start, "recorded globals"));
        }
        for &(start, end) in &taken {
            memory.add_region(Region::owned(start, end - start, "program"));
        }
        // An address the function called through is no page of the vector's, and must not come
        // to name something of the replay's own.
        taken.extend(targets(vector).map(|target| (target / PAGE * PAGE, (target / PAGE * PAGE).saturating_add(PAGE))));
        taken.extend(laid);
        taken.sort_unstable();
        let state_len = (self.shape.size() as u64).div_ceil(PAGE) * PAGE;
        let own_len = self.statics + FRAMES + state_len;
        let own = free_range(&taken, own_len).ok_or_else(|| anyhow!("{}: no room for the replay's own memory", vector.function))?;
        // The frame of a 32-bit function of the ABI level is addressed by a dword.
        if self.abi.is_some() && self.bits < 64 && (own + own_len) >> self.bits != 0 {
            bail!("{}: no room below {:#x} for the replay's own memory", vector.function, 1u64 << self.bits);
        }
        let (frames, state) = (own + self.statics, own + self.statics + FRAMES);
        memory.add_region(Region::owned(own, self.statics, "globals"));
        memory.add_region(Region::owned(frames, FRAMES, "frames"));
        memory.add_region(Region::owned(state, state_len, "state"));

        let mut vm = Vm::new(&self.module, memory);
        vm.limit = self.limit;
        vm.set_static_region(own, self.statics);
        vm.set_frame_region(frames, FRAMES);
        if !self.standalone {
            vm.memory.write(base, mapped).map_err(fault)?;
        }
        vm.place().map_err(fault)?;
        if self.abi.is_some() {
            // A pointer the program holds is an address of the image, in the bytes of the vector
            // if not in the data: it reaches the function of that address, which is the host's
            // to answer here, as the table of the runtime names it.
            if let Some(Const::Array(entries)) = self.module.global("ra_functions").and_then(|g| g.init.as_ref()) {
                for entry in entries {
                    if let Const::Struct(fields) = entry
                        && let (Some(Const::Int(address)), Some(Const::Global(name))) = (fields.first(), fields.get(1))
                    {
                        vm.alias(*address as u64, name);
                    }
                }
            }
            for target in targets(vector) {
                if vm.symbol_at(target).is_none() {
                    let name = format!("{NATIVE}{target:x}");
                    vm.bind_external(&name).map_err(fault)?;
                    vm.alias(target, &name);
                }
            }
        }
        for (address, bytes) in &vector.memory_in {
            vm.memory.write(*address, bytes).map_err(fault)?;
        }
        Ok((vm, Ranges { state: (state, state + state_len), own: (own, own + own_len) }))
    }

    /// The bytes of the words that hold one import's address in both runs: the recorded run's
    /// address of it, as its slot held it in the vector's `memory in`, and the replay's own
    /// symbol of it, which a standalone lift reads in place of the slot.
    fn same_imports(&self, vector: &Vector, vm: &Vm<'_>, recorded: &BTreeMap<u64, u8>, written: &BTreeMap<u64, u8>) -> BTreeSet<u64> {
        let width = u64::from(self.bits / 8);
        let memory_in: BTreeMap<u64, u8> =
            vector.memory_in.iter().flat_map(|(start, bytes)| (*start..).zip(bytes.iter().copied())).collect();
        let word = |bytes: &BTreeMap<u64, u8>, at: u64| {
            (at..at + width).map(|address| bytes.get(&address).copied()).collect::<Option<Vec<u8>>>().map(|b| number(&b) as u64)
        };
        let slots: HashMap<u64, String> =
            self.image.imports.iter().filter_map(|import| Some((word(&memory_in, import.iat_va)?, import.display_name()))).collect();
        let words: BTreeSet<u64> = recorded.keys().chain(written.keys()).map(|address| address / width * width).collect();
        words
            .into_iter()
            .filter(|&at| {
                let (Some(was), Some(is)) = (word(recorded, at), word(written, at)) else { return false };
                was != is && slots.get(&was).is_some_and(|name| vm.name_at(is) == Some(name.as_str()))
            })
            .flat_map(|at| at..at + width)
            .collect()
    }

    /// Where a register the vector names lies in the state.
    fn place(&self, vector: &Vector, name: &str) -> Result<(usize, usize)> {
        self.shape.place(name).ok_or_else(|| anyhow!("{}: the vector's register {name} is no register of the state", vector.function))
    }
}

/// The value of a register's bytes.
fn number(bytes: &[u8]) -> u128 {
    let mut wide = [0u8; 16];
    wide[..bytes.len()].copy_from_slice(bytes);
    u128::from_le_bytes(wide)
}

/// The value a callee outside the state's shape returned, at the type the call takes it at.
fn value_of(bits: u128, ty: &Type) -> Value {
    match ty {
        Type::Float => Value::F32(f32::from_bits(bits as u32)),
        Type::Double => Value::F64(f64::from_bits(bits as u64)),
        _ => Value::Int(bits),
    }
}

/// What a function of `signature` that returned `value` at the type `ty` left otherwise than
/// `vector` holds, of what outlives a function without a state: the result, the stack pointer
/// by what the signature pops, and the registers the function keeps for its caller, which a
/// function that has none of them cannot have changed.
fn returned(
    convention: &Convention,
    signature: &Signature,
    ty: &Type,
    vector: &Vector,
    value: &Value,
    differences: &mut Vec<Difference>,
) -> Result<()> {
    match convention.result(signature.returns, ty, &vector.exit) {
        Ok(Some(result)) if !result.is(value) => differences.push(Difference::Register {
            recorded: result.value.as_u128(),
            replayed: value.as_u128() & mask(result.bits),
            name: result.register,
        }),
        Ok(_) => {}
        Err(register) => bail!("{}: the vector's exit does not hold {register}", vector.function),
    }
    let width = mask(convention.target().bits);
    if let Some(sp) = convention.stack_pointer()
        && let (Some(entry), Some(exit)) = (held(&vector.entry, sp), held(&vector.exit, sp))
    {
        let replayed = u128::from(convention.exit_stack_pointer(signature, entry as u64));
        if exit & width != replayed {
            differences.push(Difference::Register { name: sp.to_owned(), recorded: exit & width, replayed });
        }
    }
    for name in convention.kept(signature) {
        if let (Some(entry), Some(exit)) = (held(&vector.entry, name), held(&vector.exit, name))
            && entry != exit
        {
            differences.push(Difference::Register { name: name.to_owned(), recorded: exit, replayed: entry });
        }
    }
    Ok(())
}

/// The value of the register `name` among `registers`, when they hold it.
fn held(registers: &[Register], name: &str) -> Option<u128> {
    registers.iter().find(|(register, _)| register == name).map(|(_, value)| *value)
}

/// The range of `image` as it is mapped, in pages.
fn image_range(image: &Image) -> (u64, u64) {
    let base = image.image_base();
    let len = u64::from(image.size_of_image()).max(image.mapped().len() as u64).div_ceil(PAGE) * PAGE;
    (base, base.saturating_add(len))
}

/// Gives the globals of `module` without an address of the image the addresses a vector has
/// them at: the recorded run laid out `recorded`, the module it ran, from the start of its region
/// of globals, and the vector has that region from [`GLOBALS`]. The function addresses come
/// first in that layout, so the replay, whose module has the bodies apart under names of their
/// own, lays out the module the run ran to learn it. Gives the pages the globals take.
fn relocate(module: &mut Module, recorded: &Module, image: &Image) -> Result<(u64, u64)> {
    let laid = laid_out(recorded, image)?;
    let mut end = GLOBALS;
    for g in module.globals.iter_mut().filter(|g| g.address.is_none()) {
        let &(address, last) = laid.get(&g.name).ok_or_else(|| anyhow!("the recorded module has no global {}", g.name))?;
        end = end.max(last);
        g.address = Some(address);
    }
    Ok((GLOBALS, end.div_ceil(PAGE) * PAGE))
}

/// Where the recorded run laid out the globals of `recorded`, the module it ran, that have no
/// address of the image: each global's bytes by its name, from [`GLOBALS`].
fn laid_out(recorded: &Module, image: &Image) -> Result<HashMap<String, (u64, u64)>> {
    let len = {
        let vm = Vm::new(recorded, Memory::new());
        let layout = vm.layout();
        let globals: u64 = recorded
            .globals
            .iter()
            .filter(|g| g.address.is_none())
            .map(|g| layout.size(&g.ty) + u64::from(g.align).max(layout.align(&g.ty)))
            .sum();
        let symbols = 16 * (recorded.functions.len() + recorded.declarations.len()) as u64;
        (symbols + globals + PAGE).div_ceil(PAGE) * PAGE
    };
    let image = image_range(image);
    if image.0 < GLOBALS + len && GLOBALS < image.1 {
        bail!("the image at {:#x} lies where a vector has the recorded run's globals, {GLOBALS:#x}", image.0);
    }
    let mut memory = Memory::new();
    memory.add_region(Region::owned(image.0, image.1 - image.0, "image"));
    memory.add_region(Region::owned(GLOBALS, len, "globals"));
    let mut vm = Vm::new(recorded, memory);
    vm.set_static_region(GLOBALS, len);
    vm.place().map_err(|stop| anyhow!("the recorded run's globals cannot be laid out: {stop:?}"))?;
    let mut laid = HashMap::new();
    for g in recorded.globals.iter().filter(|g| g.address.is_none()) {
        let address = vm.symbol(&g.name).ok_or_else(|| anyhow!("the recorded run laid out no global {}", g.name))?;
        laid.insert(g.name.clone(), (address, address + vm.layout().size(&g.ty).max(1)));
    }
    Ok(laid)
}

/// The pages the vector's bytes lie in, outside the ranges `laid`, as ranges in address order.
fn pages(vector: &Vector, laid: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let runs = vector.memory_in.iter().chain(&vector.memory_out).chain(vector.calls.iter().flat_map(|call| &call.effects));
    let mut pages = BTreeSet::new();
    for (address, bytes) in runs {
        if bytes.is_empty() {
            continue;
        }
        let last = address.saturating_add(bytes.len() as u64 - 1);
        pages
            .extend((address / PAGE..=last / PAGE).filter(|page| !laid.iter().any(|(start, end)| (*start..*end).contains(&(page * PAGE)))));
    }
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for page in pages {
        let start = page * PAGE;
        match ranges.last_mut() {
            Some((_, end)) if *end == start => *end = start.saturating_add(PAGE),
            _ => ranges.push((start, start.saturating_add(PAGE))),
        }
    }
    ranges
}

/// The lowest range of `len` bytes that touches none of `taken`, which is in address order.
fn free_range(taken: &[(u64, u64)], len: u64) -> Option<u64> {
    let mut at = LOWEST;
    for &(start, end) in taken {
        if start > at && start - at >= len {
            break;
        }
        at = at.max(end.checked_next_multiple_of(GRAIN)?);
    }
    at.checked_add(len).map(|_| at)
}

/// The host of a replay: the record of one vector, asked call by call.
struct Answers<'a> {
    vector: &'a Vector,
    shape: &'a Shape,
    bodies: &'a HashSet<String>,
    /// What the ABI level answers a call through; none at the levels that take a state.
    abi: Option<&'a Abi>,
    /// The callees the record holds.
    held: HashSet<&'a str>,
    /// Whether the record's last call is the one the activation stopped in.
    stops: bool,
    /// The range of the state the function runs over.
    state: (u64, u64),
    /// The range of the interpreter's own memory: the globals, the frames and the state.
    own: (u64, u64),
    /// The calls answered so far.
    next: usize,
    /// The callees the record does not hold that are running, one inside the other.
    running: usize,
    /// Whether the replay ended in the record's last call, as the record did.
    stopped: bool,
    /// Whether the call last answered takes no pointer, so it does not see the state: the raise
    /// keeps the registers in values across it, as it does across a host function's call.
    blind: bool,
    /// What the lifted function last answered popped beyond its return address, for the x86
    /// function that called it through a pointer and asks the runtime; none when the callee
    /// was no lifted function, whose pops no vector holds.
    popped: Option<u64>,
    /// The addresses the function wrote itself, outside the interpreter's own memory.
    written: BTreeSet<u64>,
    /// The bytes the function read outside the interpreter's own memory before it or an answer
    /// wrote them, as first read.
    read: BTreeMap<u64, u8>,
    /// The addresses an answer wrote.
    answer_writes: BTreeSet<u64>,
    differences: Vec<Difference>,
}

impl Answers<'_> {
    /// Takes the log of what the function did since the memory was armed.
    fn wrote(&mut self, access: Access) {
        let own = self.own;
        // The log's reads are the ones before its own writes, so they go in first.
        for (start, bytes) in access.reads {
            for (address, byte) in (start..).zip(bytes) {
                if !(own.0..own.1).contains(&address) && !self.written.contains(&address) && !self.answer_writes.contains(&address) {
                    self.read.entry(address).or_insert(byte);
                }
            }
        }
        for (start, bytes) in access.writes {
            self.written.extend((start..).take(bytes.len()).filter(|address| !(own.0..own.1).contains(address)));
        }
    }

    /// Notes a difference and gives the fault that ends the replay.
    fn differ(&mut self, difference: Difference) -> Stop {
        self.differences.push(difference);
        Stop::fault(DIFFERS)
    }

    /// Compares the arguments of a call with the record's. A function over the state has none
    /// in a vector, and a pointer into the state is the interpreter's. At the ABI level a 32-bit
    /// function's argument is the low half of the record's register, and the stack pointer a BIOS
    /// call takes is the replay's frame, not the record's.
    fn check(&mut self, index: usize, call: &Call, ty: &FnType, args: &[Value]) -> Result<(), Stop> {
        let over_state = ty.params == [Type::Ptr] && ty.ret == Type::Void;
        let replayed: Vec<u64> = if over_state { Vec::new() } else { args.iter().map(Value::as_u64).collect() };
        let (width, stacked) = match self.abi {
            Some(abi) => (mask(abi.convention.target().bits), stack_argument(&call.callee)),
            None => (u128::MAX, None),
        };
        let mut same = replayed.len() == call.args.len();
        for (n, (mine, theirs)) in replayed.iter().zip(&call.args).enumerate() {
            if stacked == Some(n) {
                continue;
            }
            if ty.params.get(n) == Some(&Type::Ptr) {
                if (self.state.0..self.state.1).contains(mine) {
                    continue;
                }
                if (self.own.0..self.own.1).contains(mine) {
                    return Err(self.differ(Difference::Pointer { index, callee: call.callee.clone(), argument: n + 1 }));
                }
            }
            same &= (u128::from(*mine) & width) == (u128::from(*theirs) & width);
        }
        if same {
            Ok(())
        } else {
            Err(self.differ(Difference::Arguments { index, callee: call.callee.clone(), recorded: call.args.clone(), replayed }))
        }
    }

    /// Counts a call as answered. The record's last call is the one the activation stopped in
    /// when the replay reads it so: then the replay stops there too, as the record did.
    fn answered(&mut self) -> Result<(), Stop> {
        self.next += 1;
        if !self.stops || self.next != self.vector.calls.len() {
            return Ok(());
        }
        self.stopped = true;
        Err(match &self.vector.left {
            Left::Exit(code) => Stop::Exit(*code as i32),
            Left::Trap { reason, .. } => Stop::fault(reason.clone()),
            other => Stop::fault(describe(other)),
        })
    }

    /// Answers a call of the ABI level, where the callee takes its own arguments and has no
    /// state: the record's next call must be of the same callee, as its level called it; what
    /// the callee wrote goes into the memory, and the result comes out of the registers the
    /// record holds, by the callee's signature.
    fn answer(&mut self, vm: &mut Vm<'_>, abi: &Abi, name: &str, ty: &FnType, args: &[Value]) -> Result<Value, Stop> {
        let vector = self.vector;
        // The pops of a call through a pointer are the runtime's to say; the record's level
        // never asked for them.
        if name == POPS_OF {
            let Some(pops) = self.popped.take() else {
                let callee = vector.calls.get(self.next.wrapping_sub(1)).map_or_else(|| name.to_owned(), |call| call.callee.clone());
                let register = abi.convention.stack_pointer().unwrap_or_default().to_owned();
                return Err(self.differ(Difference::Unanswered { index: self.next, callee, register }));
            };
            return Ok(Value::Int(u128::from(pops)));
        }
        // The raise named a device register's load or store; the record has it as the memory access
        // it was.
        if let Some(access) = DeviceCall::parse(name) {
            return named_access(vm, vector, &access, args);
        }
        let called = abi.called(name);
        let recorded = vector.calls.get(self.next);
        let index = self.next + 1;
        let Some(call) = recorded.filter(|call| called.is(call, name)) else {
            // A function the raise added has no record: it runs, its own calls answered.
            if matches!(called, Called::Other) && self.bodies.contains(name) && self.running < RUNS {
                self.running += 1;
                let result = vm.call_named(self, &format!("{name}{BODY}"), args.to_vec());
                self.running -= 1;
                return result;
            }
            let recorded = recorded.map(|call| call.callee.clone());
            return Err(self.differ(Difference::Call { index, recorded, replayed: name.to_owned() }));
        };
        // A function of the runtime is called with the same arguments at every level.
        if call.callee == name && !call.args.is_empty() {
            self.check(index, call, ty, args)?;
        }
        self.wrote(vm.memory.disarm());
        for (address, bytes) in &call.effects {
            vm.memory.write(*address, bytes)?;
            self.answer_writes.extend((*address..).take(bytes.len()));
        }
        // A 32-bit x86 callee leaves a float on the x87 stack.
        let float = matches!(ty.ret, Type::Float | Type::Double) && !abi.convention.target().is_64();
        let st0 = if float { abi.x87.and_then(|x87| x87.st0(&mut vm.memory, &ty.ret)) } else { None };
        vm.memory.arm();
        self.answered()?;
        let returns = match called {
            Called::Lifted { function, .. } => {
                let signature = abi.signatures.get(function);
                self.popped = Some(signature.map_or(0, |signature| signature.pops));
                signature.and_then(|signature| signature.returns)
            }
            Called::Native(_) => {
                self.popped = None;
                Some(Kind::Int)
            }
            Called::Other => {
                if let Some((_, bits)) = call.results.iter().find(|(register, _)| register == RETURN) {
                    return Ok(value_of(*bits, &ty.ret));
                }
                Some(Kind::Int)
            }
        };
        // No vector holds the x87 stack of a callee that is no lifted function; a lifted one's is
        // in the record's globals.
        if float {
            if !matches!(called, Called::Lifted { .. }) {
                return Err(self.differ(Difference::Unanswered { index, callee: call.callee.clone(), register: ST0.to_owned() }));
            }
            if let Some(value) = st0 {
                return Ok(value);
            }
        }
        match abi.convention.result(returns, &ty.ret, &call.results) {
            Ok(Some(result)) => Ok(result.value),
            Ok(None) => Ok(Value::Int(0)),
            Err(register) => Err(self.differ(Difference::Unanswered { index, callee: call.callee.clone(), register })),
        }
    }
}

/// A device register's access the raise made a call, as the load or store it was. The call names
/// the register by its physical address, the record by the address the program used: the mirror
/// of it, in the uncached or the cached segment, that the vector holds.
fn named_access(vm: &mut Vm<'_>, vector: &Vector, access: &DeviceCall<'_>, args: &[Value]) -> Result<Value, Stop> {
    let register = args.first().map_or(0, Value::as_u64);
    let len = usize::from(access.bits / 8);
    let held = |address: u64| {
        let mut runs = vector.memory_in.iter().chain(&vector.memory_out);
        runs.any(|(start, bytes)| (*start..*start + bytes.len() as u64).contains(&address))
    };
    let address = [0, 0xa000_0000, 0x8000_0000].map(|segment| segment | register).into_iter().find(|a| held(*a)).unwrap_or(register);
    let mut bytes = [0u8; 8];
    if access.write {
        bytes = args.get(1).map_or(0, Value::as_u64).to_le_bytes();
        vm.memory.write(address, &bytes[..len])?;
        return Ok(Value::Int(0));
    }
    vm.memory.read(address, &mut bytes[..len])?;
    Ok(Value::Int(u128::from(u64::from_le_bytes(bytes))))
}

impl Host for Answers<'_> {
    fn call(&mut self, vm: &mut Vm<'_>, name: &str, ty: &FnType, args: &[Value]) -> Result<Value, Stop> {
        if let Some(abi) = self.abi {
            return self.answer(vm, abi, name, ty, args);
        }
        let vector = self.vector;
        let recorded = vector.calls.get(self.next);
        let index = self.next + 1;
        let Some(call) = recorded.filter(|call| call.callee == name) else {
            // A callee that runs away in itself is cut short: the replay has the stack of its caller.
            if !self.held.contains(name) && self.bodies.contains(name) && self.running < RUNS {
                self.running += 1;
                let result = vm.call_named(self, &format!("{name}{BODY}"), args.to_vec());
                self.running -= 1;
                return result;
            }
            let recorded = recorded.map(|call| call.callee.clone());
            return Err(self.differ(Difference::Call { index, recorded, replayed: name.to_owned() }));
        };
        self.check(index, call, ty, args)?;
        // The answer is the callee's, not the function's: it stays out of the log.
        self.wrote(vm.memory.disarm());
        let mut returned = None;
        for (register, value) in &call.results {
            if register == RETURN {
                returned = Some(*value);
                continue;
            }
            let Some((offset, size)) = self.shape.place(register) else {
                return Err(self.differ(Difference::Answer { index, callee: call.callee.clone(), register: register.clone() }));
            };
            vm.memory.write(self.state.0 + offset as u64, &value.to_le_bytes()[..size])?;
        }
        for (address, bytes) in &call.effects {
            vm.memory.write(*address, bytes)?;
            self.answer_writes.extend((*address..).take(bytes.len()));
        }
        vm.memory.arm();
        self.blind = !ty.params.contains(&Type::Ptr);
        self.answered()?;
        Ok(returned.map_or(Value::Int(0), |bits| value_of(bits, &ty.ret)))
    }
}

/// Replays every vector against `lifted`, raised to `level`, and gives the ones that differ.
pub fn replay(image: &Image, lifted: &Lifted, level: RaiseLevel, vectors: &[Vector]) -> Result<Vec<Failure>> {
    failures(&Replayer::new(image, lifted, level)?, vectors)
}

/// Replays every vector against `lifted`, raised to the ABI level with `signatures`, and gives
/// the ones that differ.
pub fn replay_abi(image: &Image, lifted: &Lifted, signatures: &HashMap<String, Signature>, vectors: &[Vector]) -> Result<Vec<Failure>> {
    failures(&Replayer::with_signatures(image, lifted, signatures)?, vectors)
}

/// The vectors that differ under `replayer`, each numbered among the vectors of its function.
fn failures(replayer: &Replayer<'_>, vectors: &[Vector]) -> Result<Vec<Failure>> {
    let mut numbers: HashMap<&str, usize> = HashMap::new();
    let mut failures = Vec::new();
    for vector in vectors {
        let count = numbers.entry(vector.function.as_str()).or_default();
        *count += 1;
        let differences = replayer.replay(vector)?;
        if !differences.is_empty() {
            failures.push(Failure { function: vector.function.clone(), vector: *count, differences });
        }
    }
    Ok(failures)
}
