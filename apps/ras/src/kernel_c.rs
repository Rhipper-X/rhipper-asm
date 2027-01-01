//! The kernel a `PlayStation` BIOS keeps in RAM as C of a port (`ras port --kernel-c`): its
//! functions leave the port's LLVM IR for a source of their own, `kernel.c`, compiled with debug
//! information and linked in their place. They work on the processor's registers and the console's
//! memory as the IR does, so an interrupt, a system call and a change of thread find everything
//! where the console has it, and a debugger steps through the source while the console runs.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use ra_asm_ir::{BinOp, Callee, Cast, Function, Inst, Module, Operand, Terminator, Type, ValueId};
use ra_asm_lift::port::{self, SYMBOL};

/// The header of the source: the registers, the accesses and the kernel's structures.
pub(crate) const HEADER: &str = include_str!("kernel.h");

/// The blocks a lift over a kernel leaves an instruction for when it raises an exception: an
/// address no multiple of its width, a sum that overflows, a coprocessor that is off.
const RAISED: [&str; 3] = ["unaligned_", "overflow_", "unusable_"];

/// The registers as the state holds them, by index.
const REGISTERS: [&str; 34] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "s0", "s1", "s2", "s3", "s4", "s5",
    "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra", "hi", "lo",
];

/// The name of a register.
pub(crate) fn register(number: u8) -> &'static str {
    REGISTERS.get(usize::from(number)).copied().unwrap_or("no register")
}

/// The registers of coprocessor 0 the processor has, by number.
const COP0: [(u64, &str); 11] = [
    (3, "bpc"),
    (5, "bda"),
    (6, "tar"),
    (7, "dcic"),
    (8, "badvaddr"),
    (9, "bdam"),
    (11, "bpcm"),
    (12, "status"),
    (13, "cause"),
    (14, "epc"),
    (15, "prid"),
];

/// The functions of the kernel's `B0` and `C0` tables the lift has no call for, by table and
/// number, as the console's documentation names them.
const UNCALLED: [(u8, u8, &str); 25] = [
    (0xb0, 0x0e, "OpenTh"),
    (0xb0, 0x0f, "CloseTh"),
    (0xb0, 0x10, "ChangeTh"),
    (0xb0, 0x37, "FileIoctl"),
    (0xb0, 0x39, "FileIsatty"),
    (0xb0, 0x4d, "_card_info_subfunc"),
    (0xb0, 0x51, "Krom2RawAdd"),
    (0xb0, 0x53, "Krom2Offset"),
    (0xb0, 0x55, "_get_error"),
    (0xb0, 0x59, "testdevice"),
    (0xc0, 0x04, "get_free_EvCB_slot"),
    (0xc0, 0x05, "get_free_TCB_slot"),
    (0xc0, 0x06, "ExceptionHandler"),
    (0xc0, 0x09, "SysInitKernelVariables"),
    (0xc0, 0x0b, "SystemErrorC0"),
    (0xc0, 0x0d, "SetIrqAutoAck"),
    (0xc0, 0x0e, "return_zero"),
    (0xc0, 0x15, "_cdevinput"),
    (0xc0, 0x16, "_cdevscan"),
    (0xc0, 0x17, "_circgetc"),
    (0xc0, 0x18, "_circputc"),
    (0xc0, 0x19, "_ioabort"),
    (0xc0, 0x1a, "set_card_find_mode"),
    (0xc0, 0x1b, "KernelRedirect"),
    (0xc0, 0x1d, "get_card_find_mode"),
];

/// The code of a ROM by where it runs: the kernel and the shell it copies to RAM, and its own.
pub(crate) struct Bios {
    /// Each source with the physical addresses whose functions are in it.
    parts: Vec<(&'static str, std::ops::Range<u64>)>,
    /// What is known of the functions' names, by physical address.
    names: BTreeMap<u64, String>,
    /// The bytes of each part, by the physical address of its first.
    bytes: Vec<(u64, Vec<u8>)>,
    /// How its functions pass their arguments.
    pub(crate) abi: crate::real_c::Abi,
    /// The physical addresses of a module's places for the functions of others, each with the
    /// number of arguments it takes, words and singles, if that is known.
    pub(crate) stubs: HashMap<u64, Option<(usize, usize)>>,
    /// The physical addresses of the functions a module has for others.
    pub(crate) exports: HashSet<u64>,
    /// What the file says `gp` is.
    gp: Option<u32>,
    /// Its words have their high byte first.
    big: bool,
}

/// Where an address lies whichever segment reaches it.
fn physical(at: u64) -> u64 {
    at & 0x1fff_ffff
}

impl Bios {
    pub(crate) fn of(image: &ra_asm_pe::Image) -> anyhow::Result<Self> {
        let copied = image.psx_bios_parts()?;
        anyhow::ensure!(!copied.is_empty(), "the image is no ROM that keeps a kernel for RAM");
        let mut parts = Vec::new();
        let mut names = BTreeMap::new();
        let mut bytes = Vec::new();
        for (part, source) in copied.iter().zip([port::BIOS_C[0], port::BIOS_C[2]]) {
            let start = physical(part.image_base());
            parts.push((source, start..start + u64::from(part.size_of_image())));
            bytes.push((start, part.mapped().to_vec()));
        }
        for (at, name) in self::names(copied[0].mapped(), copied[0].image_base()) {
            names.entry(physical(at)).or_insert(name);
        }
        let rom = image.file();
        parts.push((port::BIOS_C[1], 0x1fc0_0000..0x1fc0_0000 + rom.len() as u64));
        for (at, name) in rom_names(rom) {
            names.entry(at).or_insert(name);
        }
        bytes.push((0x1fc0_0000, rom.to_vec()));
        Ok(Self { parts, names, bytes, abi: crate::real_c::O32, stubs: HashMap::new(), exports: HashSet::new(), gp: None, big: false })
    }

    /// The same of a PSP module, whose exports and imports have names.
    pub(crate) fn of_module(image: &ra_asm_pe::Image, takes: &HashMap<String, (usize, usize)>) -> Self {
        let mut names = BTreeMap::new();
        let mut had = HashSet::new();
        let exports = image.elf.as_ref().and_then(|elf| elf.prx.as_ref()).into_iter().flat_map(|prx| &prx.exports);
        for (library, function) in exports.flat_map(|library| library.functions.iter().map(move |f| (library, f))) {
            let name = ra_asm_pe::elf::psp_nid_name(&library.name, function.nid);
            let name = name.map_or_else(|| format!("{}_{:08X}", library.name, function.nid), str::to_owned);
            names.entry(physical(function.address)).or_insert(name);
            had.insert(physical(function.address));
        }
        // A function whose address the module has, in a table or for a call to hand on, is called by
        // others too: a driver's, which the kernel calls by its table.
        let word = |at: u64| image.read(at, 4).ok().map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()));
        for r in image.elf.as_ref().and_then(|elf| elf.prx.as_ref()).into_iter().flat_map(|prx| &prx.relocations) {
            use ra_asm_format::elf::{LowHalf, reloc};
            let named = match (r.kind, r.low) {
                (reloc::MIPS_32, _) => word(r.place),
                (reloc::MIPS_HI16, Some(low)) => {
                    let low = match low {
                        LowHalf::At(place) => word(place).map(|has| has as i16),
                        LowHalf::Value(low) => Some(low),
                    };
                    word(r.place).zip(low).map(|(high, low)| (high << 16).wrapping_add_signed(i32::from(low)))
                }
                _ => None,
            };
            had.extend(named.map(|at| physical(u64::from(at))));
        }
        let takes = |name: &Option<String>| name.as_ref().and_then(|name| takes.get(name)).copied();
        let stubs = image.imports.iter().map(|import| (physical(import.iat_va), takes(&import.name))).collect();
        for import in &image.imports {
            if let Some(name) = &import.name {
                names.insert(physical(import.iat_va), name.clone());
            }
        }
        let gp = image.global_pointer.map(|gp| gp as u32);
        Self { names, stubs, exports: had, gp, abi: crate::real_c::EABI, ..Self::of_program(image) }
    }

    /// The same of a program a console loads: one source, and no names but those of the BIOS calls
    /// it makes.
    pub(crate) fn of_program(image: &ra_asm_pe::Image) -> Self {
        let start = physical(image.image_base());
        let bytes = image.mapped().to_vec();
        // A cartridge's program is named by the ELF it was made from, where that is beside it. A
        // name of the linker's that C cannot say keeps the letters it can.
        let mut names = BTreeMap::new();
        for symbol in image.symbols.iter().filter(|s| image.n64.is_some() && s.va % 4 == 0 && image.is_code(s.va)) {
            let name: String = symbol.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
            if !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) {
                names.entry(physical(symbol.va)).or_insert(name);
            }
        }
        Self {
            parts: vec![("program.c", start..start + bytes.len() as u64)],
            names,
            bytes: vec![(start, bytes)],
            abi: if image.n64.is_some() { crate::real_c::O64 } else { crate::real_c::O32 },
            stubs: HashMap::new(),
            exports: HashSet::new(),
            gp: None,
            big: image.big_endian(),
        }
    }

    /// What a program's start gives `gp`, its small data's place: the first constant its code
    /// builds in it. A ROM's programs have none of their own.
    pub(crate) fn gp(&self) -> Option<u32> {
        if self.gp.is_some() {
            return self.gp;
        }
        let bytes = &self.bytes.first().filter(|_| self.header() == "program.h")?.1;
        let order = if self.big { u32::from_be_bytes } else { u32::from_le_bytes };
        let words: Vec<u32> = bytes.chunks_exact(4).map(|w| order([w[0], w[1], w[2], w[3]])).collect();
        words.windows(4).find_map(|w| {
            let low = w[1..].iter().find(|w| *w >> 16 == 0x279c)?;
            (w[0] >> 16 == 0x3c1c).then(|| (w[0] << 16).wrapping_add_signed(i32::from(*low as u16 as i16)))
        })
    }

    /// The header its sources include, and what the names of its stubs of BIOS calls begin with.
    pub(crate) fn header(&self) -> &'static str {
        if self.parts[0].0 == "program.c" { "program.h" } else { "bios.h" }
    }

    /// The name the function at `at` has, if one is known.
    pub(crate) fn name(&self, at: u64) -> Option<&str> {
        self.names.get(&physical(at)).map(String::as_str)
    }

    /// The word the ROM has for the address `at`.
    pub(crate) fn word(&self, at: u64) -> Option<u32> {
        let at = physical(at);
        let (start, bytes) = self.bytes.iter().find(|(start, bytes)| (*start..start + bytes.len() as u64).contains(&at))?;
        let word = bytes.get((at - start) as usize..)?.first_chunk::<4>()?;
        Some(if self.big { u32::from_be_bytes(*word) } else { u32::from_le_bytes(*word) })
    }

    /// The source the function at `at` is in.
    pub(crate) fn source(&self, at: u64) -> Option<&'static str> {
        self.parts.iter().find(|(_, range)| range.contains(&physical(at))).map(|&(source, _)| source)
    }
}

/// The names of the ROM's functions by physical address, from the `A0` table it copies to RAM:
/// the longest run of addresses of code in it, of which one that several numbers share is what
/// answers a number without a function.
fn rom_names(rom: &[u8]) -> BTreeMap<u64, String> {
    let code = 0xbfc0_0000..0xbfc0_0000 + rom.len() as u64;
    let words: Vec<u32> = rom.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
    let points = |w: u32| w.is_multiple_of(4) && (code.contains(&u64::from(w)) || (0x500..0x1_0000).contains(&(w & 0x1fff_ffff)));
    let mut table = 0..0;
    let mut start = 0;
    for (at, &w) in words.iter().enumerate() {
        if !points(w) {
            start = at + 1;
        } else if at + 1 - start > table.len() {
            table = start..at + 1;
        }
    }
    let mut out = BTreeMap::new();
    if table.len() < 0xa0 {
        return out;
    }
    let table = &words[table];
    for (number, &target) in table.iter().enumerate().take(0xb5) {
        let shared = table.iter().filter(|&&other| other == target).count() > 2;
        if let Some(call) = ra_asm_lift::raise::prototypes::psx_bios(0xa0, number as u64)
            && !shared
            && code.contains(&u64::from(target))
        {
            out.entry(physical(u64::from(target))).or_insert_with(|| call.name.to_owned());
        }
    }
    out
}

/// The names of the kernel's functions by their address, from the tables its own dispatchers go
/// through: `code` is the kernel as it lies at `base`.
pub(crate) fn names(code: &[u8], base: u64) -> BTreeMap<u64, String> {
    let word = |at: usize| code.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let physical = (base & 0x1fff_ffff) as usize;
    let mut out = BTreeMap::new();
    let mut taken = HashSet::new();
    // `addiu t0, t0, table; sll t1, t1, 2` (or of `zero`, for a table that near) is a dispatcher's: the `A0` table's comes first, whose
    // functions are the ROM's, then the `B0` table's and the `C0` table's.
    let tables = (0..code.len()).step_by(4).filter_map(|at| {
        let load = word(at)?;
        (matches!(load >> 16, 0x2408 | 0x2508) && word(at + 4)? == 0x0009_4880).then_some((at, (load & 0xffff) as usize))
    });
    let tables: Vec<(usize, usize)> = tables.take(3).collect();
    for (n, &(at, table)) in tables.iter().enumerate() {
        let vector = [0xa0u8, 0xb0, 0xc0][n];
        // Before a sum of `t0` the dispatcher has its `lui`.
        let start = if word(at).is_some_and(|w| w >> 16 == 0x2508) { at - 4 } else { at };
        out.insert(base + start as u64, format!("Call{vector:02X}"));
        let Some(first) = table.checked_sub(physical).filter(|_| n > 0) else { continue };
        for number in 0u8..0x5e {
            let Some(target) = word(first + 4 * usize::from(number)) else { break };
            let target = u64::from(target & 0x1fff_ffff);
            if target < physical as u64 || target >= (physical + code.len()) as u64 {
                // The `C0` table ends before the `B0` one starts.
                if target != 0 { break } else { continue }
            }
            let name = ra_asm_lift::raise::prototypes::psx_bios(u64::from(vector), u64::from(number))
                .map(|call| call.name)
                .or_else(|| UNCALLED.iter().find(|&&(t, n, _)| (t, n) == (vector, number)).map(|&(.., name)| name));
            if let Some(name) = name
                && taken.insert(name)
            {
                out.entry((base & !0x1fff_ffff) | target).or_insert_with(|| name.to_owned());
            }
        }
    }
    // A handler of an exception is a record beside the code: no next one yet, what takes the
    // answer of the first function, that function, and nothing. The function is named by the
    // interrupt or the exception it answers, in the order the kernel puts them in its lists.
    let inside = |at: u32| at % 4 == 0 && (physical..physical + code.len()).contains(&(at as usize & 0x1fff_ffff));
    let records = (0..code.len().saturating_sub(16)).step_by(4).filter_map(|at| {
        let (next, second, first, rest) = (word(at)?, word(at + 4)?, word(at + 8)?, word(at + 12)?);
        (next == 0 && rest == 0 && inside(first) && (second == 0 || inside(second))).then_some((first, second))
    });
    let handlers = ["Timer0Irq", "Timer1Irq", "Timer2Irq", "VblankIrq", "DefInt", "SyscallException"];
    let records: Vec<(u32, u32)> = records.collect();
    // Another kernel's records may be others: the names are of the six this order is known of.
    let known = records.windows(handlers.len()).find(|six| six.iter().map(|r| r.1 != 0).eq([true, true, true, true, false, false]));
    if let Some(known) = known {
        for (&(first, second), name) in known.iter().zip(handlers) {
            let at = |target: u32| (base & !0x1fff_ffff) | u64::from(target & 0x1fff_ffff);
            out.entry(at(first)).or_insert_with(|| name.to_owned());
            if second != 0 {
                out.entry(at(second)).or_insert_with(|| format!("{name}Second"));
            }
        }
    }
    // The short routines around coprocessor 0, by what they are.
    let routines: [(&str, &[u32]); 2] =
        [("read_cause_and_epc", &[0x4002_6800, 0x4003_7000]), ("change_thread_syscall", &[0x0000_000c, 0x03e0_0008])];
    for at in (0..code.len()).step_by(4) {
        for (name, words) in routines {
            if words.iter().enumerate().all(|(n, &w)| word(at + 4 * n) == Some(w)) {
                out.entry(base + at as u64).or_insert_with(|| name.to_owned());
            }
        }
    }
    out
}

/// Makes the functions of `module` at the addresses `kernel` ready to be read: without the checks
/// for the exceptions of their own instructions, which the kernel's code never raises, and with
/// what a block does to a register written once. Where a block of the program starts, and at each
/// call, every register holds what the console's does.
pub(crate) fn plain(module: &mut Module, kernel: impl Fn(u64) -> bool) {
    for function in module.functions.iter_mut().filter(|f| f.address.is_some_and(&kernel)) {
        unchecked(function);
        joined(function);
        registers(function);
    }
}

/// Takes the turning of bytes out of the functions of a console whose words have their high byte
/// first: the lift reads and writes its memory through one, and the console's compiler does that
/// itself.
pub(crate) fn in_its_order(module: &mut Module, ours: impl Fn(u64) -> bool) {
    for function in module.functions.iter_mut().filter(|f| f.address.is_some_and(&ours)) {
        let mut turned: HashMap<ValueId, Operand> = HashMap::new();
        for block in &mut function.blocks {
            block.instrs.retain(|instruction| {
                let Inst::Call { callee: Callee::Direct(name), args, .. } = &instruction.inst else { return true };
                let (Some(result), [(_, value)]) = (instruction.result, &args[..]) else { return true };
                if !name.starts_with("llvm.bswap.") {
                    return true;
                }
                // A value turned twice is what it was.
                let value = match value {
                    Operand::Local(v) => turned.get(v).unwrap_or(value).clone(),
                    other => other.clone(),
                };
                turned.insert(result, value);
                false
            });
        }
        let of = |operand: &mut Operand| {
            if let Operand::Local(v) = operand
                && let Some(value) = turned.get(v)
            {
                *operand = value.clone();
            }
        };
        for block in &mut function.blocks {
            block.instrs.iter_mut().flat_map(|i| i.inst.operands_mut()).for_each(of);
            block.terminator.operands_mut().into_iter().for_each(of);
        }
    }
}

fn unchecked(function: &mut Function) {
    let raised: Vec<bool> = function.blocks.iter().map(|b| RAISED.iter().any(|prefix| b.name.starts_with(prefix))).collect();
    for block in &mut function.blocks {
        if let Terminator::CondBr { then, els, .. } = &block.terminator
            && raised[then.0 as usize]
        {
            block.terminator = Terminator::Br(*els);
        }
    }
    for (block, _) in function.blocks.iter_mut().zip(&raised).filter(|(_, raised)| **raised) {
        block.instrs.clear();
        block.terminator = Terminator::Unreachable;
    }
}

/// Joins a block to the one before it where that goes nowhere else and nothing else comes to it:
/// what a check had split is one block again.
fn joined(function: &mut Function) {
    if function.blocks.iter().flat_map(|b| &b.instrs).any(|i| matches!(i.inst, Inst::Phi { .. })) {
        return;
    }
    let mut from = vec![0usize; function.blocks.len()];
    for next in function.blocks.iter().flat_map(|b| b.terminator.successors()) {
        from[next.0 as usize] += 1;
    }
    for at in 0..function.blocks.len() {
        while let Terminator::Br(next) = function.blocks[at].terminator {
            let next = next.0 as usize;
            let split = ["aligned_", "ok_", "usable_"].iter().any(|prefix| function.blocks[next].name.starts_with(prefix));
            if next == at || next == 0 || from[next] != 1 || !split {
                break;
            }
            let instrs = std::mem::take(&mut function.blocks[next].instrs);
            let terminator = std::mem::replace(&mut function.blocks[next].terminator, Terminator::Unreachable);
            function.blocks[at].instrs.extend(instrs);
            function.blocks[at].terminator = terminator;
        }
    }
}

/// Reads a register a block has written from the value it wrote, drops a write the same block
/// writes over before anything can look at the register, and folds what that leaves constant.
fn registers(function: &mut Function) {
    // The pointers the state's registers are reached through, and the pointers made of the
    // address of a global (coprocessor 0's, `gp`), which are the global's.
    let mut register: HashMap<ValueId, i128> = HashMap::new();
    let mut known: HashMap<ValueId, Operand> = HashMap::new();
    // What a sum adds to what, for the sums of sums.
    let mut sums: HashMap<ValueId, (Operand, i32)> = HashMap::new();
    // The 32-bit value a register's 64 bits are the extension of.
    let mut extended: HashMap<ValueId, Operand> = HashMap::new();
    for block in &mut function.blocks {
        let mut held: HashMap<i128, Operand> = HashMap::new();
        let mut written: HashMap<i128, usize> = HashMap::new();
        let mut gone: BTreeSet<usize> = BTreeSet::new();
        for (at, instruction) in block.instrs.iter_mut().enumerate() {
            for operand in instruction.inst.operands_mut() {
                if let Operand::Local(v) = operand
                    && let Some(value) = known.get(v)
                {
                    *operand = value.clone();
                }
            }
            let result = instruction.result;
            match &instruction.inst {
                Inst::Gep { base_ty: Type::Named(name), indices, .. } if name == "State" => {
                    if let [(_, Operand::Int(0)), (_, Operand::Int(0)), (_, Operand::Int(n))] = indices[..]
                        && let Some(result) = result
                    {
                        register.insert(result, n);
                    }
                }
                Inst::Load { ptr: Operand::Local(p), ty: Type::Int(64), .. } if register.contains_key(p) => {
                    let (n, Some(result)) = (register[p], result) else { continue };
                    if let Some(value) = held.get(&n) {
                        known.insert(result, value.clone());
                        gone.insert(at);
                    } else {
                        held.insert(n, Operand::Local(result));
                    }
                }
                Inst::Store { ptr: Operand::Local(p), value, ty: Type::Int(64), .. } if register.contains_key(p) => {
                    let n = register[p];
                    held.insert(n, value.clone());
                    if let Some(over) = written.insert(n, at) {
                        gone.insert(over);
                    }
                }
                // Whatever is called may look at the registers and write them.
                Inst::Call { callee, .. } if !matches!(callee, Callee::Direct(name) if name.starts_with("llvm.")) => {
                    held.clear();
                    written.clear();
                }
                Inst::Cast { cast, from, value, to } => {
                    let Some(result) = result else { continue };
                    match (cast, value) {
                        (Cast::IntToPtr, Operand::Address { .. }) => {
                            known.insert(result, value.clone());
                        }
                        (Cast::SExt, _) if (from, to) == (&Type::I32, &Type::I64) => {
                            if let Operand::Int(n) = value {
                                known.insert(result, Operand::Int(i128::from(*n as i32)));
                            } else {
                                extended.insert(result, value.clone());
                            }
                        }
                        (Cast::ZExt, Operand::Int(n)) if (from, to) == (&Type::I32, &Type::I64) => {
                            known.insert(result, Operand::Int(i128::from(*n as u32)));
                        }
                        (Cast::Trunc, Operand::Int(n)) if *to == Type::I32 => {
                            known.insert(result, Operand::Int(i128::from(*n as i32)));
                        }
                        (Cast::Trunc, Operand::Local(wide)) if (from, to) == (&Type::I64, &Type::I32) => {
                            if let Some(value) = extended.get(wide) {
                                known.insert(result, value.clone());
                            }
                        }
                        _ => {}
                    }
                }
                Inst::Bin { op, ty: Type::Int(32), lhs, rhs, .. } => {
                    let Some(result) = result else { continue };
                    let value = match (op, lhs, rhs) {
                        (op, Operand::Int(a), Operand::Int(b)) => {
                            let (a, b) = (*a as i32, *b as i32);
                            match op {
                                BinOp::Add => Some(a.wrapping_add(b)),
                                BinOp::Sub => Some(a.wrapping_sub(b)),
                                BinOp::Or => Some(a | b),
                                BinOp::And => Some(a & b),
                                BinOp::Xor => Some(a ^ b),
                                BinOp::Shl if (0..32).contains(&b) => Some(a.wrapping_shl(b.cast_unsigned())),
                                _ => None,
                            }
                            .map(|n| Operand::Int(i128::from(n)))
                        }
                        (BinOp::Add | BinOp::Sub | BinOp::Or | BinOp::Xor | BinOp::Shl, a, Operand::Int(0)) => Some(a.clone()),
                        (BinOp::Add | BinOp::Or, Operand::Int(0), b) => Some(b.clone()),
                        _ => None,
                    };
                    if let Some(value) = value {
                        known.insert(result, value);
                        continue;
                    }
                    let sum = match (op, lhs, rhs) {
                        (BinOp::Add, a, Operand::Int(n)) | (BinOp::Add, Operand::Int(n), a) => Some((a.clone(), *n as i32)),
                        (BinOp::Sub, a, Operand::Int(n)) => Some((a.clone(), (*n as i32).wrapping_neg())),
                        _ => None,
                    };
                    if let Some((mut of, mut more)) = sum {
                        if let Operand::Local(inner) = &of
                            && let Some((first, n)) = sums.get(inner)
                        {
                            (of, more) = (first.clone(), more.wrapping_add(*n));
                        }
                        if more == 0 {
                            known.insert(result, of);
                            continue;
                        }
                        sums.insert(result, (of.clone(), more));
                        if let Inst::Bin { op, lhs, rhs, .. } = &mut instruction.inst {
                            (*op, *lhs, *rhs) = (BinOp::Add, of, Operand::Int(i128::from(more)));
                        }
                    }
                }
                _ => {}
            }
        }
        for operand in block.terminator.operands_mut() {
            if let Operand::Local(v) = operand
                && let Some(value) = known.get(v)
            {
                *operand = value.clone();
            }
        }
        let mut at = 0;
        block.instrs.retain(|_| {
            at += 1;
            !gone.contains(&(at - 1))
        });
    }
    // A value of one block read in another the walk came to first.
    function.replace_uses(&known);
}

/// Takes the functions of `bios` out of `module`, which is ready for a compiler, and gives them as
/// C, each source with its name.
pub(crate) fn take(module: &mut Module, bios: &Bios) -> Vec<(&'static str, String)> {
    let (mut taken, kept): (Vec<_>, Vec<_>) =
        std::mem::take(&mut module.functions).into_iter().partition(|f| f.address.is_some_and(|at| bios.source(at).is_some()));
    module.functions = kept;
    for function in &taken {
        module.declare(ra_asm_ir::Declaration { name: function.name.clone(), ty: function.ty.clone(), conv: function.conv, attrs: vec![] });
    }
    // The code at one place reached through two segments was lifted for each: it is one function,
    // of the segment that comes first here, and the others are entries of it.
    let segment = |at: u64| [4, 5, 0].iter().position(|&s| s == at >> 29 & 7).unwrap_or(3);
    taken.sort_by_key(|f| f.address.map(|at| (physical(at), segment(at))));
    // Every function the sources name, by its symbol: what C calls it, and whether it is another's.
    let mut symbols: BTreeMap<String, String> = BTreeMap::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut last: Option<(u64, String)> = None;
    taken.retain(|function| {
        let at = physical(function.address.unwrap_or_default());
        if let Some((_, name)) = last.as_ref().filter(|(before, _)| *before == at) {
            symbols.insert(function.name.clone(), name.clone());
            return false;
        }
        let plain = function.name.strip_prefix(SYMBOL).unwrap_or(&function.name);
        let mut name = bios.names.get(&at).map_or(plain, String::as_str).replace('.', "_");
        if !used.insert(name.clone()) {
            name = format!("{name}_{at:x}");
            used.insert(name.clone());
        }
        symbols.insert(function.name.clone(), name.clone());
        last = Some((at, name));
        true
    });
    for function in &mut taken {
        for instruction in function.blocks.iter_mut().flat_map(|b| &mut b.instrs) {
            if let Inst::Call { callee: Callee::Direct(name), .. } = &mut instruction.inst
                && let Some(plain) = name.strip_prefix(SYMBOL)
            {
                let known = symbols.entry(name.clone()).or_insert_with(|| plain.replace('.', "_"));
                name.clone_from(known);
            }
        }
        function.name = symbols[&function.name].clone();
        function.linkage = ra_asm_ir::Linkage::External;
    }
    let mut out = Vec::new();
    for source in port::BIOS_C {
        let (own, others): (Vec<_>, Vec<_>) = taken.into_iter().partition(|f| f.address.is_some_and(|at| bios.source(at) == Some(source)));
        taken = others;
        if !own.is_empty() {
            out.push((source, written(module, own, &symbols, source)));
        }
    }
    out
}

/// The functions `taken` as the source `file`; `symbols` are what C calls each symbol.
fn written(module: &Module, taken: Vec<Function>, symbols: &BTreeMap<String, String>, file: &str) -> String {
    let own = Module {
        name: "bios".to_owned(),
        triple: module.triple.clone(),
        data_layout: module.data_layout.clone(),
        types: module.types.clone(),
        globals: module.globals.clone(),
        declarations: module.declarations.clone(),
        functions: taken,
        ..Module::default()
    };
    let unit = ra_asm_emit::emit_unit(&own, &ra_asm_emit::COptions::default());
    let what = match file {
        "kernel.c" => "the kernel the BIOS keeps in RAM",
        "rom.c" => "the code of the BIOS that runs in its ROM",
        _ => "the shell of the BIOS",
    };
    let mut out = format!("// Generated by ras port: {what}.\n");
    if file == "kernel.c" {
        out.push_str("#define RA_KERNEL_DEBUG\n");
    }
    out.push_str("#include \"kernel.h\"\n\n");
    // A source's own are static, so that one called `exit` is not the C library's, and a
    // debugger knows them by these names; the rest of the port calls them through the entries
    // at the end.
    let called: HashSet<&str> = own
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instrs)
        .filter_map(|i| if let Inst::Call { callee: Callee::Direct(name), .. } = &i.inst { Some(name.as_str()) } else { None })
        .collect();
    let own: HashSet<&str> = own.functions.iter().map(|f| f.name.as_str()).collect();
    let mut declared: HashSet<&str> = HashSet::new();
    for (symbol, name) in symbols {
        if own.contains(name.as_str()) {
            if declared.insert(name) {
                let _ = writeln!(out, "static void {name}(struct cpu *cpu);");
            }
        } else if called.contains(name.as_str()) && declared.insert(name) {
            let _ = writeln!(out, "void {name}(struct cpu *cpu) __asm__(\"{symbol}\");");
        }
    }
    for function in &unit.functions {
        out.push('\n');
        for line in function.text.lines() {
            let line = readable(line);
            if line.starts_with("void ") {
                out.push_str("static ");
            }
            if !line.trim().is_empty() {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
    out.push('\n');
    for (symbol, name) in symbols.iter().filter(|(_, name)| own.contains(name.as_str())) {
        let entry = symbol.strip_prefix(SYMBOL).unwrap_or(symbol).replace('.', "_");
        let _ = writeln!(out, "ENTRY void entry_{entry}(struct cpu *cpu) __asm__(\"{symbol}\");");
        let _ = writeln!(out, "void entry_{entry}(struct cpu *cpu) {{ {name}(cpu); }}");
    }
    out
}

/// A line of the backend's C in the words of `kernel.h`: the registers by name, the accesses and
/// the addresses as an assembler writes them.
fn readable(line: &str) -> String {
    let mut line = line.replace("uint8_t * state", "struct cpu *cpu").replace("uint8_t *state", "struct cpu *cpu");
    if let Some(at) = line.find(" RA_ENTER(") {
        line.truncate(at);
    }
    let field = |line: &str, open: &str, name: &dyn Fn(u64) -> Option<String>| {
        let mut out = String::new();
        let mut rest = line;
        while let Some(at) = rest.find(open) {
            let number: String = rest[at + open.len()..].chars().take_while(char::is_ascii_digit).collect();
            let end = at + open.len() + number.len();
            let found = number.parse().ok().filter(|_| rest[end..].starts_with(')')).and_then(name);
            out.push_str(&rest[..at]);
            match found {
                Some(name) => {
                    out.push_str(&name);
                    rest = &rest[end + 1..];
                }
                None => {
                    out.push_str(open);
                    rest = &rest[at + open.len()..];
                }
            }
        }
        out + rest
    };
    let register = |n: u64| REGISTERS.get(usize::try_from(n).ok()?).map(|name| format!("cpu->{name}"));
    let cop0 = |offset: u64| COP0.iter().find(|(n, _)| n * 8 == offset).map(|(_, name)| format!("cop0.{name}"));
    line = field(&line, "RA_U64(state + ", &register);
    line = field(&line, "RA_U64((uint8_t *)&ra_cop0 + ", &cop0);
    line = line.replace("RA_U64(state)", "cpu->zero").replace("RA_U64((uint8_t *)&ra_gp)", "ra_gp").replace("RA_U64(&ra_gp)", "ra_gp");
    // A register takes the sign of the word written to it, which the assignment gives it.
    for left in ["cpu->", "cop0.", "ra_gp"] {
        if line.trim_start().starts_with(left) {
            line = line.replacen(" = (uint64_t)(int32_t)", " = (int32_t)", 1);
        }
    }
    line = line.replace("ra_tick(state, ", "AT(").replace("(state, ", "(cpu, ").replace("(state)", "(cpu)");
    for (from, to) in [("32", "w"), ("16", "h"), ("8", "b")] {
        let unsigned = if from == "32" { "" } else { "u" };
        line = line.replace(&format!("ra_ld{from}("), &format!("l{to}{unsigned}(")).replace(&format!("ra_st{from}("), &format!("s{to}("));
    }
    // The accesses take their address and what they store as words.
    line = line.replace("lw((uint64_t)lw(", "lw(lw(");
    for access in ["lw(", "lhu(", "lbu(", "sw(", "sh(", "sb("] {
        for wide in ["(uint64_t)(uint32_t)", "(uint64_t)"] {
            line = line.replace(&format!("{access}{wide}"), access);
        }
    }
    if line.trim_start().starts_with("sw(") {
        for of in ["cpu->", "cop0.", "ra_gp"] {
            line = line.replace(&format!(", (uint32_t){of}"), &format!(", {of}"));
        }
    }
    line = numbers(&line);
    for (address, name) in [
        ("0x100", "CHAINS"),
        ("0x108", "PROCESS"),
        ("0x110", "THREADS"),
        ("0x114", "THREADS_SIZE"),
        ("0x120", "EVENTS"),
        ("0x124", "EVENTS_SIZE"),
        ("0x140", "FILES"),
        ("0x150", "DEVICES"),
    ] {
        line = line.replace(&format!("lw({address})"), &format!("lw({name})")).replace(&format!("sw({address},"), &format!("sw({name},"));
    }
    line
}

/// The numbers of a line of C from 256 up in hexadecimal, and without the suffix a constant that
/// is compared or assigned needs not.
fn numbers(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let digits = rest[at..].find(|c: char| !c.is_ascii_alphanumeric() && c != '_').map_or(rest.len(), |n| at + n);
        let (before, word) = (&rest[..at], &rest[at..digits]);
        out.push_str(before);
        rest = &rest[digits..];
        // The end of a name.
        if before.ends_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            out.push_str(word);
            continue;
        }
        let number = word.trim_end_matches(['u', 'l']);
        let suffix = &word[number.len()..];
        let value = if let Some(hex) = number.strip_prefix("0x") { u64::from_str_radix(hex, 16) } else { number.parse() };
        let Ok(value) = value else {
            out.push_str(word);
            continue;
        };
        let ends = rest.starts_with([')', ';', ',']) && [" = ", "== ", "!= ", "& ", "| ", ", ", "("].iter().any(|b| before.ends_with(b));
        let suffix = if ends || value > u64::from(u32::MAX) { "" } else { suffix };
        let _ = if value < 256 { write!(out, "{value}{suffix}") } else { write!(out, "{value:#x}{suffix}") };
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A kernel of nothing but the three dispatchers and their tables: the functions of a table
    /// are named by the vector its dispatcher answers.
    #[test]
    fn names_come_from_the_dispatchers_tables() {
        let base = 0x8000_0500u64;
        let mut code = vec![0u8; 0x800];
        let mut put = |at: u64, word: u32| code[(at - 0x500) as usize..][..4].copy_from_slice(&word.to_le_bytes());
        // A0: `addiu t0, zero, 0x200; sll t1, t1, 2`, the table outside the part.
        put(0x5c4, 0x2408_0200);
        put(0x5c8, 0x0009_4880);
        // B0 and C0: `lui t0, 0; addiu t0, t0, table; sll t1, t1, 2`.
        for (at, table) in [(0x5e0, 0x874), (0x600, 0x674)] {
            put(at, 0x3c08_0000);
            put(at + 4, 0x2508_0000 | table);
            put(at + 8, 0x0009_4880);
        }
        put(0x874 + 4 * 0x08, 0x0000_0b00);
        put(0x674 + 4 * 0x06, 0x0000_0c80);
        let names = names(&code, base);
        let name = |at: u64| names.get(&at).map(String::as_str);
        assert_eq!(name(0x8000_05c4), Some("CallA0"));
        assert_eq!(name(0x8000_05e0), Some("CallB0"));
        assert_eq!(name(0x8000_0600), Some("CallC0"));
        assert_eq!(name(0x8000_0b00), Some("OpenEvent"));
        assert_eq!(name(0x8000_0c80), Some("ExceptionHandler"));
    }

    #[test]
    fn a_line_reads_in_the_words_of_the_header() {
        assert_eq!(readable("    RA_U64(state + 4) = (uint64_t)(int32_t)x;"), "    cpu->a0 = (int32_t)x;");
        assert_eq!(readable("    ra_call(state, target);"), "    ra_call(cpu, target);");
    }
}
