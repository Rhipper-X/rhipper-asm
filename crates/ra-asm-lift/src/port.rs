//! A console program's lift as a program of this machine: the machine-level module made ready for
//! a compiler, and the C source that ties what the compiler makes of it to the run.
//!
//! The compiled functions are the module's own, `void f(ptr state)` each, and run in the same
//! run the interpreter makes ([`ra_asm_ir::interp::native`]): the console's machine, its
//! exceptions and the processor for the code no function has are the run's, whichever of the
//! functions are compiled. What a compiled function cannot do itself it calls for:
//!
//! - an access to the program's memory, `ra_ld<bits>(address)` and `ra_st<bits>(address, value)`:
//!   the console's address space has its RAM through three segments and its devices' registers
//!   among them, which no pointer of this machine reaches;
//! - the look at the machine where a block of the program starts, `ra_tick(state, address,
//!   instructions)`, which counts the block's instructions for the console's clock and is
//!   where an interrupt is taken, and `ra_step(instructions)` for the instructions of a block
//!   the lift split off another;
//! - the runtime's functions the lift names (`ra_call`, `ra_psx_exception`, the GTE's
//!   commands), each through one entry of the run, by its number.
//!
//! [`nativize`] rewrites the module so, and [`source`] writes the C beside it: the calls above,
//! the table of the functions by their addresses, the ROM's bytes and the `main` that hands
//! them all to the run. [`tables`] writes what the run reads of the lift, which [`start`] gives
//! back as the port starts, so the port does not lift its programs again.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

use ra_asm_ir::{CallConv, Callee, Cast, Const, Declaration, FnType, Function, Inst, Instruction, Module, Operand, Type, ValueId};

use crate::Lifted;

/// The look at the machine where a block starts: `void ra_tick(ptr state, i64 address, i64 n)`.
pub const TICK: &str = "ra_tick";
/// The instructions of a block that is no start of one: `void ra_step(i64 n)`.
pub const STEP: &str = "ra_step";
/// The globals of the module the run reads and writes too: the compiled program's own copies
/// are the ones the run uses.
pub const SHARED_GLOBALS: [&str; 3] = [crate::state::N64_COP0, crate::state::PSX_GP, crate::state::PSX_GTE];

/// The name of the load or the store of `bits` bits.
fn accessor(store: bool, bits: u16) -> String {
    format!("ra_{}{bits}", if store { "st" } else { "ld" })
}

/// The width of a type an accessor moves.
fn bits_of(ty: &Type) -> Option<u16> {
    match ty {
        Type::Int(bits @ (8 | 16 | 32 | 64)) => Some(*bits),
        _ => None,
    }
}

/// What starts the symbol of each function of the compiled module: no C name has a dot, so a
/// function the program names as a system library does (a `PlayStation` library's
/// `EnterCriticalSection`, a `main`) is no symbol the port's own C runtime links.
pub const SYMBOL: &str = "ra.";

/// Rewrites the machine-level `module` for a compiler: every access to the program's memory a
/// call of its accessor, a look at the machine where each block of the program starts, and each
/// function under its name after [`SYMBOL`]. The functions keep their types and what they
/// compute.
pub fn nativize(module: &mut Module) {
    symbols(module);
    for bits in [8u16, 16, 32, 64] {
        let ty = Type::Int(bits);
        module.declare(Declaration {
            name: accessor(false, bits),
            ty: FnType::new(ty.clone(), vec![Type::I64]),
            conv: CallConv::C,
            attrs: vec![],
        });
        module.declare(Declaration {
            name: accessor(true, bits),
            ty: FnType::new(Type::Void, vec![Type::I64, ty]),
            conv: CallConv::C,
            attrs: vec![],
        });
    }
    module.declare(Declaration { name: TICK.into(), ty: tick_type(), conv: CallConv::C, attrs: vec![] });
    module.declare(Declaration { name: STEP.into(), ty: step_type(), conv: CallConv::C, attrs: vec![] });
    for function in &mut module.functions {
        accesses(function);
        ticks(function);
    }
}

/// Gives each function defined in `module` its name after [`SYMBOL`], in its definition and
/// wherever the module names it: a call, an operand, a global's initializer.
fn symbols(module: &mut Module) {
    fn operand(operand: &mut Operand, rename: &impl Fn(&mut String)) {
        if let Operand::Global(name) | Operand::Address { global: name, .. } = operand {
            rename(name);
        }
    }
    fn constant(value: &mut Const, rename: &impl Fn(&mut String)) {
        match value {
            Const::Global(name) | Const::Address { global: name, .. } => rename(name),
            Const::Array(items) | Const::Struct(items) => {
                for item in items {
                    constant(item, rename);
                }
            }
            _ => {}
        }
    }
    let defined: BTreeSet<String> = module.functions.iter().map(|f| f.name.clone()).collect();
    let rename = |name: &mut String| {
        if defined.contains(name.as_str()) {
            *name = format!("{SYMBOL}{name}");
        }
    };
    for function in &mut module.functions {
        rename(&mut function.name);
        for block in &mut function.blocks {
            for instruction in &mut block.instrs {
                if let Inst::Call { callee: Callee::Direct(name), .. } = &mut instruction.inst {
                    rename(name);
                }
                for o in instruction.inst.operands_mut() {
                    operand(o, &rename);
                }
            }
            for o in block.terminator.operands_mut() {
                operand(o, &rename);
            }
        }
    }
    for global in &mut module.globals {
        if let Some(init) = &mut global.init {
            constant(init, &rename);
        }
    }
}

fn tick_type() -> FnType {
    FnType::new(Type::Void, vec![Type::Ptr, Type::I64, Type::I64])
}

fn step_type() -> FnType {
    FnType::new(Type::Void, vec![Type::I64])
}

/// Makes each load and store through an address of the program (a pointer made of an
/// integer) a call of its accessor. An access to the state or to a global of the module goes
/// through a pointer of this machine and stays as it is.
fn accesses(function: &mut Function) {
    let addresses: HashMap<ValueId, (Type, Operand)> = function
        .blocks
        .iter()
        .flat_map(|b| &b.instrs)
        .filter_map(|i| match (&i.inst, i.result) {
            (Inst::Cast { cast: Cast::IntToPtr, from, value, .. }, Some(result)) => Some((result, (from.clone(), value.clone()))),
            _ => None,
        })
        .collect();
    if addresses.is_empty() {
        return;
    }
    for block in 0..function.blocks.len() {
        let mut at = 0;
        while at < function.blocks[block].instrs.len() {
            let instruction = &function.blocks[block].instrs[at];
            let (store, ty, pointer) = match &instruction.inst {
                Inst::Load { ty, ptr, .. } => (None, ty.clone(), ptr.local()),
                Inst::Store { ty, value, ptr, .. } => (Some(value.clone()), ty.clone(), ptr.local()),
                _ => (None, Type::Void, None),
            };
            let (Some(bits), Some((from, address))) = (bits_of(&ty), pointer.and_then(|p| addresses.get(&p)).cloned()) else {
                at += 1;
                continue;
            };
            let site = instruction.address;
            // The address at 64 bits, as the accessor takes it: a narrower one zero-extended.
            let address = if from == Type::I64 {
                address
            } else {
                let wide = function.new_value("address", Type::I64);
                let inst = Inst::Cast { cast: Cast::ZExt, from, value: address, to: Type::I64 };
                function.blocks[block].instrs.insert(at, Instruction { result: Some(wide), inst, address: site });
                at += 1;
                Operand::Local(wide)
            };
            let (fn_ty, args) = match store {
                Some(value) => (FnType::new(Type::Void, vec![Type::I64, ty.clone()]), vec![(Type::I64, address), (ty, value)]),
                None => (FnType::new(ty, vec![Type::I64]), vec![(Type::I64, address)]),
            };
            let callee = Callee::Direct(accessor(args.len() == 2, bits));
            function.blocks[block].instrs[at].inst = Inst::Call { fn_ty, callee, args, tail: false };
            at += 1;
        }
    }
}

/// Puts the look at the machine at the start of each block of the program, after its phis,
/// with the count of the program's instructions the block holds; a block the lift split off
/// another counts its own.
fn ticks(function: &mut Function) {
    if function.ty.params != [Type::Ptr] {
        return;
    }
    let Some(&state) = function.params.first() else { return };
    for block in &mut function.blocks {
        let instructions = block.instrs.iter().filter_map(|i| i.address).collect::<BTreeSet<u64>>().len() as i64;
        if instructions == 0 && block.address.is_none() {
            continue;
        }
        let first = block.instrs.iter().position(|i| !matches!(i.inst, Inst::Phi { .. })).unwrap_or(block.instrs.len());
        let inst = match block.address {
            Some(address) => Inst::Call {
                fn_ty: tick_type(),
                callee: Callee::Direct(TICK.into()),
                args: vec![(Type::Ptr, Operand::Local(state)), (Type::I64, (address as i64).into()), (Type::I64, instructions.into())],
                tail: false,
            },
            None => Inst::Call {
                fn_ty: step_type(),
                callee: Callee::Direct(STEP.into()),
                args: vec![(Type::I64, instructions.into())],
                tail: false,
            },
        };
        block.instrs.insert(first, Instruction { result: None, inst, address: block.address });
    }
}

/// The mark a port's tables start with, with the version of their layout.
const TABLES: &[u8; 8] = b"ra-tab01";

/// What the run of a port reads of the lift, for [`start`] to give back without lifting again:
/// the address width and the instruction set, the functions by their addresses, the entry, the
/// code the program copies into RAM with its functions' ranges, the loads the run's clock hides
/// cycles of, and the machine-level module as its text, which the run interprets where the port
/// has no compiled code. Written before [`nativize`], from the module the run runs.
pub fn tables(lifted: &Lifted) -> Vec<u8> {
    let mut out = TABLES.to_vec();
    put(&mut out, u64::from(lifted.bits));
    put(&mut out, isa_code(lifted.isa));
    put(&mut out, u64::from(lifted.standalone));
    match lifted.entry {
        Some(entry) => {
            put(&mut out, 1);
            put(&mut out, entry);
        }
        None => put(&mut out, 0),
    }
    put(&mut out, lifted.functions.len() as u64);
    for (&address, name) in &lifted.functions {
        put(&mut out, address);
        put_bytes(&mut out, name.as_bytes());
    }
    let windows: std::collections::BTreeMap<u64, u8> = lifted.windows.iter().map(|(&at, &window)| (at, window)).collect();
    put(&mut out, windows.len() as u64);
    for (at, window) in windows {
        put(&mut out, at);
        put(&mut out, u64::from(window));
    }
    put(&mut out, lifted.resident.len() as u64);
    for part in &lifted.resident {
        put(&mut out, part.tag);
        put(&mut out, part.start);
        put_bytes(&mut out, &part.bytes);
        put(&mut out, part.functions.len() as u64);
        for (&entry, ranges) in &part.functions {
            put(&mut out, entry);
            put(&mut out, ranges.len() as u64);
            for &(start, end) in ranges {
                put(&mut out, start);
                put(&mut out, end);
            }
        }
        put(&mut out, part.continuations.len() as u64);
        for &at in &part.continuations {
            put(&mut out, at);
        }
    }
    put_bytes(&mut out, lifted.module.to_ll().as_bytes());
    out
}

/// The lift a port's run runs, from the [`tables`] the port holds: no lift runs.
pub fn start(tables: &[u8]) -> anyhow::Result<Lifted> {
    let mut r = Reader { bytes: tables };
    anyhow::ensure!(r.take(TABLES.len())? == TABLES, "the port holds no tables of this run's");
    let bits = u32::try_from(r.word()?)?;
    let isa = match r.word()? {
        0 => crate::Isa::X86,
        1 => crate::Isa::Arm64,
        2 => crate::Isa::Arm32,
        3 => crate::Isa::Mips,
        4 => crate::Isa::MipsN32,
        other => anyhow::bail!("the port's tables name an instruction set {other} the run does not know"),
    };
    let standalone = r.word()? != 0;
    let entry = if r.word()? == 0 { None } else { Some(r.word()?) };
    let mut functions = std::collections::BTreeMap::new();
    for _ in 0..r.word()? {
        let address = r.word()?;
        functions.insert(address, r.text()?.to_owned());
    }
    let mut windows = HashMap::new();
    for _ in 0..r.word()? {
        let at = r.word()?;
        windows.insert(at, u8::try_from(r.word()?)?);
    }
    let mut resident = Vec::new();
    for _ in 0..r.word()? {
        let (tag, from) = (r.word()?, r.word()?);
        let bytes = r.bytes()?.to_vec();
        let mut functions = std::collections::BTreeMap::new();
        for _ in 0..r.word()? {
            let entry = r.word()?;
            let mut ranges = Vec::new();
            for _ in 0..r.word()? {
                ranges.push((r.word()?, r.word()?));
            }
            functions.insert(entry, ranges);
        }
        let mut continuations = BTreeSet::new();
        for _ in 0..r.word()? {
            continuations.insert(r.word()?);
        }
        resident.push(crate::Resident { tag, start: from, bytes, functions, continuations });
    }
    let module = ra_asm_ir::parse::parse(r.text()?).map_err(|e| anyhow::anyhow!("the port's module does not read back: {e}"))?;
    anyhow::ensure!(r.bytes.is_empty(), "the port's tables go on past their end");
    Ok(Lifted {
        module,
        imports: BTreeSet::new(),
        functions,
        runtime: std::collections::BTreeMap::new(),
        thunks: std::collections::BTreeMap::new(),
        eh: false,
        entry,
        roots: BTreeSet::new(),
        wrappers: BTreeSet::new(),
        fastcall: BTreeSet::new(),
        sysv: false,
        data: Vec::new(),
        vtables: Vec::new(),
        host_objects: false,
        standalone,
        bits,
        isa,
        x87: crate::X87Unit::Double,
        relocated: std::collections::HashSet::new(),
        traced_calls: std::collections::BTreeMap::new(),
        initializer_tables: Vec::new(),
        bound: HashMap::new(),
        attach: Vec::new(),
        devices: None,
        resident,
        windows,
        warnings: Vec::new(),
    })
}

fn isa_code(isa: crate::Isa) -> u64 {
    match isa {
        crate::Isa::X86 => 0,
        crate::Isa::Arm64 => 1,
        crate::Isa::Arm32 => 2,
        crate::Isa::Mips => 3,
        crate::Isa::MipsN32 => 4,
    }
}

fn put(out: &mut Vec<u8>, word: u64) {
    out.extend_from_slice(&word.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// The tables [`start`] reads, from their front.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> anyhow::Result<&'a [u8]> {
        anyhow::ensure!(self.bytes.len() >= n, "the port's tables end early");
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Ok(head)
    }

    fn word(&mut self) -> anyhow::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }

    fn bytes(&mut self) -> anyhow::Result<&'a [u8]> {
        let n = usize::try_from(self.word()?)?;
        self.take(n)
    }

    fn text(&mut self) -> anyhow::Result<&'a str> {
        Ok(std::str::from_utf8(self.bytes()?)?)
    }
}

/// The C source beside the compiled module of `lifted`: the program's calls on the run, the
/// table of its functions by their addresses, the image's bytes (`image.bin`, embedded), the
/// run's [`tables`] (`tables.bin`, embedded) and the `main` that gives them to the run. `module`
/// is the module [`nativize`] made.
pub fn source(lifted: &Lifted) -> String {
    let module = &lifted.module;
    let mut out = String::new();
    let _ = writeln!(out, "// Generated by ras port. What ties the compiled program to its run: build with");
    let _ = writeln!(out, "//   clang -O2 -std=c23 program.ll port.c ra_asm_port.dll.lib -o <name>.exe");
    out.push_str(PRELUDE);
    // The runtime's functions the module names, each through the run's one entry by its number.
    let lifted_name = |symbol: &str| symbol.strip_prefix(SYMBOL).unwrap_or(symbol).to_owned();
    let defined: BTreeSet<String> = module.functions.iter().map(|f| lifted_name(&f.name)).collect();
    let own = |name: &str| name == TICK || name == STEP || name.starts_with("ra_ld") || name.starts_with("ra_st");
    let imports: Vec<&Declaration> = module
        .declarations
        .iter()
        .filter(|d| !d.name.starts_with("llvm.") && !own(&d.name) && !defined.contains(d.name.as_str()))
        .collect();
    for (index, declaration) in imports.iter().enumerate() {
        let _ = writeln!(
            out,
            "uint64_t {}(uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t a4, uint64_t a5) {{ return ra_host.call({index}, a0, a1, a2, a3, a4, a5); }}",
            declaration.name
        );
    }
    let _ = writeln!(out, "static const char *const ra_imports[] = {{");
    for declaration in &imports {
        let _ = writeln!(out, "    \"{}\",", declaration.name);
    }
    let _ = writeln!(out, "    0\n}};");
    // The functions, by the addresses the program has them at.
    let by_name: HashMap<&str, u64> = lifted.functions.iter().map(|(address, name)| (name.as_str(), *address)).collect();
    let functions: Vec<(u64, &str)> = module
        .functions
        .iter()
        .filter_map(|f| by_name.get(lifted_name(&f.name).as_str()).map(|address| (*address, f.name.as_str())))
        .collect();
    // A function's name in the module may be none of C's: each is declared by its address,
    // under the symbol the module gives it.
    for (address, name) in &functions {
        let _ = writeln!(out, "void ra_f_{address:x}(void *state) __asm__(\"{name}\");");
    }
    let _ = writeln!(out, "static const ra_function ra_functions[] = {{");
    for (address, _) in &functions {
        let _ = writeln!(out, "    {{ {address:#x}ull, ra_f_{address:x} }},");
    }
    let _ = writeln!(out, "    {{ 0, 0 }}\n}};");
    // The globals the run shares with the program.
    let shared: Vec<&str> = SHARED_GLOBALS.into_iter().filter(|name| module.globals.iter().any(|g| g.name == *name)).collect();
    for name in &shared {
        let _ = writeln!(out, "extern unsigned char {name}[];");
    }
    let _ = writeln!(out, "static const ra_global ra_globals[] = {{");
    for name in &shared {
        let _ = writeln!(out, "    {{ \"{name}\", {name} }},");
    }
    let _ = writeln!(out, "    {{ 0, 0 }}\n}};");
    out.push_str(MAIN);
    out
}

/// The types of the tables, the run's entries and the accessors.
const PRELUDE: &str = r#"#include <stdint.h>

typedef struct ra_function { uint64_t address; void (*code)(void *state); } ra_function;
typedef struct ra_global { const char *name; void *at; } ra_global;
// The run's entries, which the run fills in before it calls the program.
typedef struct ra_host {
    uint64_t (*load)(uint64_t address, uint64_t bytes);
    void (*store)(uint64_t address, uint64_t bytes, uint64_t value);
    void (*tick)(void *state, uint64_t address, uint64_t instructions);
    uint64_t (*call)(uint64_t import, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t a4, uint64_t a5);
    // The instructions the program ran since the run last counted them, and how many of them
    // the run lets go by before it looks at its machine again.
    uint64_t steps;
    uint64_t budget;
    // The run has something for the program where its next block starts: an interrupt.
    uint64_t boundary;
    // The loads and the stores the program made in its RAM itself, since the run last counted.
    uint64_t loads;
    uint64_t stores;
    // The console's RAM, which the program reads and writes itself: where it is on this
    // machine, the segments of the address space that reach it (a bit each, by the address's
    // top three bits), what of an address is its place there, the places the RAM answers at
    // and what of a place is the byte's offset, the RAM repeating over them. No RAM while the
    // limit is zero.
    uint64_t ram;
    uint64_t segments;
    uint64_t fold;
    uint64_t ram_limit;
    uint64_t ram_wrap;
    // The ranges of the RAM a store must go through the run for, each an offset and a length:
    // code the program copied there, which the run has compiled functions for while it stays.
    uint64_t watched[4][2];
} ra_host_t;
typedef struct ra_port {
    const unsigned char *image;
    uint64_t image_size;
    const ra_function *functions;
    const char *const *imports;
    const ra_global *globals;
    ra_host_t *host;
    const unsigned char *tables;
    uint64_t tables_size;
} ra_port;
__declspec(dllimport) int ra_port_main(const ra_port *port, int argc, char **argv);

static ra_host_t ra_host;

// Where the `bytes` at `address` are when they are RAM the program reads itself: an aligned
// access that lies in the RAM through a segment that reaches it. Null for any other, which the
// run answers, one of this machine among them: the console's are zero or sign extended.
static inline unsigned char *ra_ram(uint64_t address, uint64_t bytes) {
    if (address >> 32 && address != (uint64_t)(int64_t)(int32_t)address) return 0;
    uint32_t a = (uint32_t)address;
    uint64_t place = a & ra_host.fold;
    if (!((ra_host.segments >> (a >> 29)) & 1) || place >= ra_host.ram_limit || (a & (bytes - 1))) return 0;
    return (unsigned char *)(uintptr_t)(ra_host.ram + (place & ra_host.ram_wrap));
}

// The same for a store, which the run also takes when it lands in a range it watches.
static inline unsigned char *ra_ram_store(uint64_t address, uint64_t bytes) {
    unsigned char *at = ra_ram(address, bytes);
    if (!at) return 0;
    uint64_t offset = (uint64_t)(uintptr_t)at - ra_host.ram;
    for (int n = 0; n < 4; n++)
        if (offset - ra_host.watched[n][0] < ra_host.watched[n][1]) return 0;
    return at;
}

#define RA_LOAD(bits, bytes) \
    uint##bits##_t ra_ld##bits(uint64_t address) { \
        unsigned char *at = ra_ram(address, bytes); \
        if (!at) return (uint##bits##_t)ra_host.load(address, bytes); \
        uint##bits##_t value; \
        __builtin_memcpy(&value, at, bytes); \
        ra_host.loads++; \
        return value; \
    }
#define RA_STORE(bits, bytes) \
    void ra_st##bits(uint64_t address, uint##bits##_t value) { \
        unsigned char *at = ra_ram_store(address, bytes); \
        if (!at) { ra_host.store(address, bytes, value); return; } \
        __builtin_memcpy(at, &value, bytes); \
        ra_host.stores++; \
    }
RA_LOAD(8, 1) RA_LOAD(16, 2) RA_LOAD(32, 4) RA_LOAD(64, 8)
RA_STORE(8, 1) RA_STORE(16, 2) RA_STORE(32, 4) RA_STORE(64, 8)

// Where a block of the program starts: its instructions count, and the run looks at its machine
// when that many have gone by or it has something for the program.
void ra_tick(void *state, uint64_t address, uint64_t instructions) {
    ra_host.steps += instructions;
    if (ra_host.steps >= ra_host.budget || ra_host.boundary) ra_host.tick(state, address, 0);
}
void ra_step(uint64_t instructions) { ra_host.steps += instructions; }

"#;

/// The image's bytes, the run's tables and the entry.
const MAIN: &str = r#"
static const unsigned char ra_image[] = {
#embed "image.bin"
};
static const unsigned char ra_tables[] = {
#embed "tables.bin"
};

int main(int argc, char **argv) {
    const ra_port port = { ra_image, sizeof ra_image, ra_functions, ra_imports, ra_globals, &ra_host, ra_tables, sizeof ra_tables };
    return ra_port_main(&port, argc, argv);
}
"#;

#[cfg(test)]
mod tests;
