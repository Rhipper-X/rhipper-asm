//! The Emotion Engine's code compiled as a whole machine runs it: a [`Region`] the run found, lifted
//! as any R5900 function is and lowered onto the interpreter's own core.
//!
//! The lift gives a function on `%State`. Here each register of it becomes the core's, each access
//! to the program's memory goes through the tables of the core's pages, and what the function
//! cannot do goes back to the run: a call or a jump through a register returns with the core at
//! its target, an instruction the lift does not cover is the interpreter's from inside the
//! function, and one that would raise an exception stops the function before it, for the
//! interpreter to run into.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use ra_asm_analysis::{Block, Function, Kind, Reach, Terminator as T};
use ra_asm_arch::{Flow, Instr, Prefixes};
use ra_asm_ir::{BlockId, CallConv, Callee, Cast, FnType, Inst, Instruction, Module, Operand, Terminator, Type, ValueId};
use ra_asm_pe::Image;
use ra_asm_platform::ps2::native::{End, Offsets, Processor, Region};

use crate::state::{MIPS_ACC, MIPS_HI, MIPS_LO, MIPS_UPPER, STATE_TYPE};
use crate::x86::trap;
use crate::{Lifted, function_name};

/// Where the image of a region has its code.
const PLACE: u32 = 0x10_0000;

/// The IR and the C of a library with the functions of some regions.
pub struct Source {
    pub ll: String,
    pub c: String,
}

/// What the lift of every region starts from.
pub struct Lifts {
    lifted: Lifted,
    offsets: Offsets,
}

impl Lifts {
    pub fn new(offsets: Offsets) -> anyhow::Result<Self> {
        // A program of one return, for the lift's own record of an R5900 program.
        let image = image(PLACE, &[0x03e0_0008, 0])?;
        let mut lifted = crate::lift(&image, &ra_asm_analysis::analyze(&image));
        lifted.functions.clear();
        lifted.module.functions.clear();
        Ok(Self { lifted, offsets })
    }

    /// The library of `regions`, no two at one address.
    pub fn compile(&mut self, regions: &[Region]) -> anyhow::Result<Source> {
        let mut module = Module::x86_64_windows("ee");
        for region in regions {
            module.functions.push(self.region(region)?);
        }
        let mut ll = scoped(&module.to_ll());
        ll.push_str(&runtime(&self.offsets));
        let intrinsics: BTreeSet<String> = module.functions.iter().flat_map(intrinsics).collect();
        for declaration in intrinsics {
            let _ = writeln!(ll, "{declaration}");
        }
        Ok(Source { ll, c: source(&self.offsets, regions) })
    }

    /// [`Self::compile`] for part `n` of one program: each name others would have too is the part's.
    pub fn compile_part(&mut self, regions: &[Region], n: usize) -> anyhow::Result<Source> {
        let Source { mut ll, mut c } = self.compile(regions)?;
        for name in ["go_in", "run", "back", "leave", "f32_ftz", "ee"] {
            c = c.replace(&format!("ra_{name}"), &format!("ra{n}_{name}"));
            ll = ll.replace(&format!("@ra_{name}"), &format!("@ra{n}_{name}"));
        }
        ll = ll.replace("@F_", &format!("@P{n}_"));
        c = c.replace("\"F_", &format!("\"P{n}_")).replace("__declspec(dllexport) ", "");
        Ok(Source { ll, c })
    }

    fn region(&mut self, region: &Region) -> anyhow::Result<ra_asm_ir::Function> {
        let first = region.blocks.iter().map(|b| b.start).min().unwrap_or(region.entry);
        let last = region.blocks.iter().map(|b| b.start + 4 * b.words.len() as u32).max().unwrap_or(first);
        let mut words = vec![0; ((last - first) / 4).max(2) as usize];
        for block in &region.blocks {
            let at = ((block.start - first) / 4) as usize;
            for (to, &word) in words[at..].iter_mut().zip(&block.words) {
                // The caches are not here: what is done to them is nothing.
                *to = if matches!(word >> 26, 47 | 51) { 0 } else { word };
            }
        }
        // The image has the code where no address of the console's has a mirror.
        let image = image(PLACE, &words)?;
        let function = function(region);
        let mut lifted = crate::mips::lift_region(&image, &mut self.lifted, &function, u64::from(first).wrapping_sub(u64::from(PLACE)));
        self.lifted.warnings.clear();
        lower(&mut lifted, region, &self.offsets)?;
        Ok(lifted)
    }
}

/// An R5900 program of `words` at `at`.
fn image(at: u32, words: &[u32]) -> anyhow::Result<Image> {
    const HEAD: u32 = 0x1000;
    /// Executable, read and write; the N32 ABI's flag with the R5900's machine.
    const FLAGS: u32 = 0x2092_4001;
    let size = 4 * words.len() as u32;
    // The segment's place in the file and in memory agree within a page.
    let offset = HEAD + (at & 0xfff);
    let mut file = b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
    file.extend([2u16, 8].iter().flat_map(|v| v.to_le_bytes()));
    file.extend([1u32, at, 52, 0, FLAGS].iter().flat_map(|v| v.to_le_bytes()));
    file.extend([52u16, 32, 1, 40, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
    file.extend([1u32, offset, at, at, size, size, 7, 0x1000].iter().flat_map(|v| v.to_le_bytes()));
    file.resize(offset as usize, 0);
    file.extend(words.iter().flat_map(|v| v.to_le_bytes()));
    Image::parse(file)
}

fn function(region: &Region) -> Function {
    let instruction = |address: u32| Instr {
        address: u64::from(address),
        len: 4,
        mnemonic: String::new(),
        text: String::new(),
        operands: Vec::new(),
        flow: Flow::Next,
        prefixes: Prefixes::default(),
        registers: Vec::new(),
        reads_memory: false,
        writes_memory: false,
        code: 0,
    };
    let blocks = region.blocks.iter().map(|block| {
        let end = block.start + 4 * block.words.len() as u32;
        Block {
            start: u64::from(block.start),
            end: u64::from(end),
            instrs: (block.start..end).step_by(4).map(instruction).collect(),
            terminator: match block.end {
                End::Falls(to) => T::FallThrough(u64::from(to)),
                End::Jump(to) => T::Jump(u64::from(to)),
                End::Branch { taken, after } => T::CondJump { taken: u64::from(taken), fallthrough: u64::from(after) },
                End::Register => T::IndirectJump,
                End::Call => T::NoReturnCall(0),
                End::Leaves(_) => T::Invalid,
            },
        }
    });
    Function {
        entry: u64::from(region.entry),
        name: function_name(u64::from(region.entry)),
        symbol: None,
        object: None,
        kind: Kind::Normal,
        blocks: blocks.collect(),
        calls: Vec::new(),
        import_calls: Vec::new(),
        tail_calls: Vec::new(),
        local_calls: Vec::new(),
        noreturn: false,
        origins: Vec::new(),
        strings: Vec::new(),
        register_import_calls: HashMap::new(),
        traced_calls: std::collections::BTreeMap::new(),
        virtuals: Vec::new(),
        reach: Reach::default(),
    }
}

// region The lowering

fn call(name: &str, returns: Type, args: Vec<(Type, Operand)>) -> Inst {
    let fn_ty = FnType::new(returns, args.iter().map(|(ty, _)| ty.clone()).collect());
    Inst::Call { fn_ty, callee: Callee::Direct(name.to_owned()), args, tail: false }
}

/// Where the register the field path `indices` names in `%State` is in the core.
fn offset(indices: &[(Type, Operand)], offsets: &Offsets) -> Option<usize> {
    let number = |at: usize| match indices.get(at) {
        Some((_, Operand::Int(n))) => usize::try_from(*n).ok(),
        None => Some(0),
        _ => None,
    };
    let (field, n) = (number(1)?, number(2)?);
    let words = offsets.of == Processor::Io;
    let whole = |n: usize| match n {
        _ if n < 32 => Some(offsets.general + if words { 4 } else { 16 } * n),
        _ if n == usize::from(MIPS_HI) => Some(offsets.hi),
        _ if n == usize::from(MIPS_LO) => Some(offsets.lo),
        _ => None,
    };
    match field {
        0 => whole(n),
        // The I/O processor has the words of its registers and nothing else.
        _ if words => None,
        2 if n == 0 => Some(offsets.condition),
        3 => Some(offsets.float + 4 * n),
        _ if field as i64 == MIPS_UPPER => whole(n).map(|at| at + 8),
        _ if field as i64 == MIPS_ACC => Some(offsets.accumulator),
        _ => None,
    }
}

/// Lowers a region's function onto the core.
#[allow(clippy::too_many_lines)]
fn lower(function: &mut ra_asm_ir::Function, region: &Region, offsets: &Offsets) -> anyhow::Result<()> {
    let state = function.params[0];
    let slots: HashSet<u64> = region.slots().into_iter().map(u64::from).collect();
    // An instruction in a branch's slot is run again with its branch.
    let site = |at: u64| i128::from(if slots.contains(&at) { at - 4 } else { at });
    let addresses: HashMap<ValueId, (Type, Operand)> = function
        .blocks
        .iter()
        .flat_map(|b| &b.instrs)
        .filter_map(|i| match (&i.inst, i.result) {
            (Inst::Cast { cast: Cast::IntToPtr, from, value, .. }, Some(result)) => Some((result, (from.clone(), value.clone()))),
            _ => None,
        })
        .collect();
    let counts: HashMap<u64, usize> = region.blocks.iter().map(|b| (u64::from(b.start), b.words.len())).collect();
    let me = || (Type::Ptr, Operand::Local(state));
    // Where the registers of a core of words are: the lift holds each as the 64 bits its sign
    // makes of it, which the R5900's instructions on words leave.
    let mut words: HashSet<ValueId> = HashSet::new();
    for at in 0..function.blocks.len() {
        let old = std::mem::take(&mut function.blocks[at].instrs);
        let mut new: Vec<Instruction> = Vec::with_capacity(old.len());
        for mut instruction in old {
            let ip = instruction.address.unwrap_or(0);
            let push = |new: &mut Vec<Instruction>, result, inst| new.push(Instruction { result, inst, address: Some(ip) });
            match instruction.inst {
                Inst::Gep { base_ty: Type::Named(ref name), ref indices, .. } if name == STATE_TYPE => {
                    let to = offset(indices, offsets).ok_or_else(|| anyhow::anyhow!("{ip:#x}: a register the core has not"))?;
                    instruction.inst = Inst::Gep {
                        base_ty: Type::I8,
                        ptr: Operand::Local(state),
                        indices: vec![(Type::I64, Operand::Int(to as i128))],
                        inbounds: true,
                    };
                    if offsets.of == Processor::Io {
                        words.extend(instruction.result);
                    }
                    new.push(instruction);
                }
                Inst::Load { ty: Type::I64, ref ptr, align, volatile } if ptr.local().is_some_and(|p| words.contains(&p)) => {
                    let word = function.new_value("register.w", Type::I32);
                    push(&mut new, Some(word), Inst::Load { ty: Type::I32, ptr: ptr.clone(), align: align.min(4), volatile });
                    instruction.inst = Inst::Cast { cast: Cast::SExt, from: Type::I32, value: Operand::Local(word), to: Type::I64 };
                    new.push(instruction);
                }
                Inst::Store { ty: Type::I64, ref value, ref ptr, align, volatile } if ptr.local().is_some_and(|p| words.contains(&p)) => {
                    let word = function.new_value("register.w", Type::I32);
                    let cast = Inst::Cast { cast: Cast::Trunc, from: Type::I64, value: value.clone(), to: Type::I32 };
                    push(&mut new, Some(word), cast);
                    let (value, ptr) = (Operand::Local(word), ptr.clone());
                    instruction.inst = Inst::Store { ty: Type::I32, value, ptr, align: align.min(4), volatile };
                    new.push(instruction);
                }
                Inst::Load { ref ty, ref ptr, .. } if ptr.local().is_some_and(|p| addresses.contains_key(&p)) => {
                    let (from, address) = &addresses[&ptr.local().expect("the guard has it")];
                    let address = if *from == Type::I32 {
                        address.clone()
                    } else {
                        let word = function.new_value("address.w", Type::I32);
                        push(
                            &mut new,
                            Some(word),
                            Inst::Cast { cast: Cast::Trunc, from: from.clone(), value: address.clone(), to: Type::I32 },
                        );
                        Operand::Local(word)
                    };
                    let Type::Int(bits) = ty else { anyhow::bail!("{ip:#x}: a load of {ty:?}") };
                    let args = vec![me(), (Type::I32, address), (Type::I32, Operand::Int(site(ip)))];
                    instruction.inst = call(&format!("ra_rd{bits}"), ty.clone(), args);
                    new.push(instruction);
                }
                Inst::Store { ref ty, ref ptr, ref value, .. } if ptr.local().is_some_and(|p| addresses.contains_key(&p)) => {
                    let (from, address) = &addresses[&ptr.local().expect("the guard has it")];
                    let address = if *from == Type::I32 {
                        address.clone()
                    } else {
                        let word = function.new_value("address.w", Type::I32);
                        push(
                            &mut new,
                            Some(word),
                            Inst::Cast { cast: Cast::Trunc, from: from.clone(), value: address.clone(), to: Type::I32 },
                        );
                        Operand::Local(word)
                    };
                    let Type::Int(bits) = ty else { anyhow::bail!("{ip:#x}: a store of {ty:?}") };
                    let args = vec![me(), (Type::I32, address), (Type::I32, Operand::Int(site(ip))), (ty.clone(), value.clone())];
                    instruction.inst = call(&format!("ra_wr{bits}"), Type::Void, args);
                    new.push(instruction);
                }
                Inst::Call { callee: Callee::Direct(ref name), ref args, .. } if name == "ra_call" => {
                    let target = match &args[1].1 {
                        Operand::Int(n) => Operand::Int(*n & 0xffff_ffff),
                        value => {
                            let word = function.new_value("target.w", Type::I32);
                            let cast = Inst::Cast { cast: Cast::Trunc, from: Type::I64, value: value.clone(), to: Type::I32 };
                            push(&mut new, Some(word), cast);
                            Operand::Local(word)
                        }
                    };
                    push(&mut new, None, call("ra_go", Type::Void, vec![me(), (Type::I32, target)]));
                    function.blocks[at].terminator = Terminator::Ret(None);
                    break;
                }
                Inst::Call { callee: Callee::Direct(ref name), ref args, .. } if name == "ra_trap" || name == "ra_unsupported" => {
                    let (Operand::Int(place), Operand::Int(code)) = (&args[0].1, &args[1].1) else {
                        anyhow::bail!("{ip:#x}: a trap at no address")
                    };
                    let place = *place as u64 & 0xffff_ffff;
                    // Where the region ends the run goes on; any other stops for the interpreter.
                    if name == "ra_trap" && *code == i128::from(trap::INVALID) {
                        push(&mut new, None, call("ra_go", Type::Void, vec![me(), (Type::I32, Operand::Int(i128::from(place)))]));
                    } else {
                        push(&mut new, None, call("ra_stop", Type::Void, vec![me(), (Type::I32, Operand::Int(site(place)))]));
                    }
                    function.blocks[at].terminator = Terminator::Ret(None);
                    break;
                }
                Inst::Call { callee: Callee::Direct(ref name), .. } if name == "ra_interpret" => {
                    let word = region.word(ip as u32).unwrap_or(0);
                    // `sync` has nothing to wait for: every access before it is through.
                    if offsets.of == Processor::Main && word & 0xfc00_003f == 0xf {
                        continue;
                    }
                    let args = vec![me(), (Type::I32, Operand::Int(i128::from(ip))), (Type::I32, Operand::Int(i128::from(word)))];
                    instruction.inst = call("ra_interpret", Type::Void, args);
                    new.push(instruction);
                }
                // The float unit's flags are the core's.
                Inst::Call { ref mut fn_ty, callee: Callee::Direct(ref name), ref mut args, .. } if name.starts_with("ra_f32_") => {
                    fn_ty.params.insert(0, Type::Ptr);
                    args.insert(0, me());
                    new.push(instruction);
                }
                Inst::Phi { .. } => anyhow::bail!("{ip:#x}: a phi in a lift of the machine's level"),
                _ => new.push(instruction),
            }
        }
        // Where a block of the program starts its instructions count, or the run has its turn.
        // The lift's own blocks, of a trap or a choice, have an instruction's address and no count.
        let block = &function.blocks[at];
        let start = block.address.filter(|start| block.name == format!("b_{start:x}"));
        let count = start.and_then(|start| counts.get(&start)).copied().filter(|&count| count > 0);
        if let (Some(start), Some(count)) = (start, count) {
            let (body, out) = (BlockId(function.blocks.len() as u32), BlockId(function.blocks.len() as u32 + 1));
            let more = function.new_value("more", Type::I1);
            let args = vec![me(), (Type::I32, Operand::Int(count as i128))];
            let head = Instruction { result: Some(more), inst: call("ra_tick", Type::I1, args), address: None };
            let going = std::mem::replace(
                &mut function.blocks[at].terminator,
                Terminator::CondBr { cond: Operand::Local(more), then: body, els: out },
            );
            function.blocks[at].instrs = vec![head];
            let block = |id: BlockId, name: String, instrs, terminator| ra_asm_ir::Block { id, name, instrs, terminator, address: None };
            let go = call("ra_go", Type::Void, vec![me(), (Type::I32, Operand::Int(i128::from(start)))]);
            let go = Instruction { result: None, inst: go, address: None };
            function.blocks.push(block(body, format!("in_{start:x}"), new, going));
            function.blocks.push(block(out, format!("out_{start:x}"), vec![go], Terminator::Ret(None)));
        } else {
            function.blocks[at].instrs = new;
        }
    }
    if region.entries != [region.entry] {
        enter_anywhere(function, region, offsets);
    }
    function.conv = CallConv::C;
    Ok(())
}

/// Has the function start at the block the core stands at, of those it may be entered at.
fn enter_anywhere(function: &mut ra_asm_ir::Function, region: &Region, offsets: &Offsets) {
    let state = function.params[0];
    // Nothing goes back to the first block, so what is in it can move.
    let moved = BlockId(function.blocks.len() as u32);
    let (name, address) = (function.blocks[0].name.clone(), function.blocks[0].address);
    let (instrs, going) =
        (std::mem::take(&mut function.blocks[0].instrs), std::mem::replace(&mut function.blocks[0].terminator, Terminator::Unreachable));
    function.blocks.push(ra_asm_ir::Block { id: moved, name, instrs, terminator: going, address });
    let at: HashMap<&str, BlockId> = function.blocks[1..].iter().map(|b| (b.name.as_str(), b.id)).collect();
    let cases = region.entries.iter().filter_map(|&entry| Some((i128::from(entry), *at.get(format!("b_{entry:x}").as_str())?))).collect();
    let (place, pc) = (function.new_value("place", Type::Ptr), function.new_value("at", Type::I32));
    let offset = vec![(Type::I64, Operand::Int(offsets.pc as i128))];
    let first = &mut function.blocks[0];
    "way".clone_into(&mut first.name);
    first.address = None;
    first.instrs = vec![
        Instruction {
            result: Some(place),
            inst: Inst::Gep { base_ty: Type::I8, ptr: Operand::Local(state), indices: offset, inbounds: true },
            address: None,
        },
        Instruction {
            result: Some(pc),
            inst: Inst::Load { ty: Type::I32, ptr: Operand::Local(place), align: 4, volatile: false },
            address: None,
        },
    ];
    first.terminator = Terminator::Switch { ty: Type::I32, value: Operand::Local(pc), default: moved, cases };
}

/// The declarations of the intrinsics a function calls.
fn intrinsics(function: &ra_asm_ir::Function) -> Vec<String> {
    let calls = function.blocks.iter().flat_map(|b| &b.instrs).filter_map(|i| match &i.inst {
        Inst::Call { fn_ty, callee: Callee::Direct(name), .. } if name.starts_with("llvm.") || name.starts_with("ra_f32_") => {
            let params: Vec<String> = fn_ty.params.iter().map(ToString::to_string).collect();
            Some(format!("declare {} @{name}({})", fn_ty.ret, params.join(", ")))
        }
        _ => None,
    });
    calls.collect()
}

/// The text with every access to the core marked as none to the program's memory, which the
/// accesses of [`runtime`] say of theirs: a store of the program's leaves the registers.
fn scoped(ll: &str) -> String {
    let mut out = String::with_capacity(ll.len() + ll.len() / 4);
    for line in ll.lines() {
        let (line, note) = line.split_at(line.find("  ; ").unwrap_or(line.len()));
        out.push_str(line);
        let inst = line.trim_start();
        if inst.starts_with("store ") || inst.starts_with('%') && inst.contains(" = load ") {
            out.push_str(", !alias.scope !9000, !noalias !9001");
        }
        out.push_str(note);
        out.push('\n');
    }
    out
}

/// The functions every region is made of, in IR, for the compiler to put in place.
fn runtime(offsets: &Offsets) -> String {
    let core = ", !alias.scope !9000, !noalias !9001";
    let memory = ", !alias.scope !9001, !noalias !9000";
    let mut out = String::new();
    let _ = write!(
        out,
        "
!9000 = !{{!9002}}
!9001 = !{{!9003}}
!9002 = distinct !{{!9002, !9004}}
!9003 = distinct !{{!9003, !9004}}
!9004 = distinct !{{!9004}}
!9005 = !{{!\"branch_weights\", i32 2000, i32 1}}

declare void @ra_leave(ptr) noreturn

define internal void @ra_go(ptr %s, i32 %at) alwaysinline {{
  %p = getelementptr i8, ptr %s, i64 {pc}
  store i32 %at, ptr %p{core}
  ret void
}}

define internal void @ra_stop(ptr %s, i32 %at) alwaysinline {{
  %p = getelementptr i8, ptr %s, i64 {pc}
  store i32 %at, ptr %p{core}
  %q = getelementptr i8, ptr %s, i64 {stopped}
  store i32 1, ptr %q{core}
  ret void
}}

define internal i1 @ra_tick(ptr %s, i32 %n) alwaysinline {{
  %p = getelementptr i8, ptr %s, i64 {left}
  %left = load i32, ptr %p{core}
  %more = icmp sgt i32 %left, 0
  %after = sub i32 %left, %n
  %kept = select i1 %more, i32 %after, i32 %left
  store i32 %kept, ptr %p{core}
  ret i1 %more
}}

define internal void @ra_interpret(ptr %s, i32 %at, i32 %word) noinline {{
  %p = getelementptr i8, ptr %s, i64 {step}
  %f = load ptr, ptr %p
  %r = call i32 %f(ptr %s, i32 %at, i32 %word)
  %z = icmp eq i32 %r, 0
  br i1 %z, label %leave, label %on
leave:
  call void @ra_leave(ptr %s)
  unreachable
on:
  ret void
}}

define internal void @ra_load(ptr %s, i32 %a, i32 %size, i32 %site) noinline cold {{
  %q = getelementptr i8, ptr %s, i64 {stopped}
  %p = getelementptr i8, ptr %s, i64 {load}
  %f = load ptr, ptr %p
  %r = call i32 %f(ptr %s, i32 %a, i32 %size, i32 %site)
  %z = icmp eq i32 %r, 0
  br i1 %z, label %leave, label %on
leave:
  store i32 1, ptr %q
  call void @ra_leave(ptr %s)
  unreachable
on:
  ret void
}}

define internal void @ra_store(ptr %s, i32 %a, i32 %size, i32 %site, i64 %low, i64 %high) noinline cold {{
  %q = getelementptr i8, ptr %s, i64 {stopped}
  %p = getelementptr i8, ptr %s, i64 {store}
  %f = load ptr, ptr %p
  %r = call i32 %f(ptr %s, i32 %a, i32 %size, i32 %site, i64 %low, i64 %high)
  %z = icmp eq i32 %r, 0
  br i1 %z, label %leave, label %on
leave:
  store i32 1, ptr %q
  call void @ra_leave(ptr %s)
  unreachable
on:
  ret void
}}
",
        pc = offsets.pc,
        stopped = offsets.stopped,
        left = offsets.left,
        step = offsets.step,
        load = offsets.load,
        store = offsets.store,
    );
    for bits in [8u32, 16, 32, 64, 128] {
        let bytes = bits / 8;
        for store in [false, true] {
            let (table, name) = if store { (offsets.writes, "wr") } else { (offsets.reads, "rd") };
            let (returns, more) = if store { ("void".to_owned(), format!(", i{bits} %v")) } else { (format!("i{bits}"), String::new()) };
            let _ = write!(
                out,
                "
define internal {returns} @ra_{name}{bits}(ptr %s, i32 %a, i32 %site{more}) alwaysinline {{
  %tp = getelementptr i8, ptr %s, i64 {table}
  %t = load ptr, ptr %tp{core}
  %page = lshr i32 %a, 12
  %index = zext i32 %page to i64
  %ep = getelementptr i64, ptr %t, i64 %index
  %base = load i64, ptr %ep{core}
  %there = icmp ne i64 %base, 0
  %low = and i32 %a, {mask}
  %even = icmp eq i32 %low, 0
  %fast = and i1 %there, %even
  br i1 %fast, label %direct, label %slow, !prof !9005
direct:
  %within = and i32 %a, 4095
  %w = zext i32 %within to i64
  %h = add i64 %base, %w
  %hp = inttoptr i64 %h to ptr
",
                mask = bytes - 1,
            );
            if store {
                let (low, high) = match bits {
                    128 => (
                        "  %l = trunc i128 %v to i64\n  %vh = lshr i128 %v, 64\n  %u = trunc i128 %vh to i64\n".to_owned(),
                        "i64 %l, i64 %u",
                    ),
                    64 => (String::new(), "i64 %v, i64 0"),
                    _ => (format!("  %l = zext i{bits} %v to i64\n"), "i64 %l, i64 0"),
                };
                let _ = write!(
                    out,
                    "  store i{bits} %v, ptr %hp, align 1{memory}\n  ret void\nslow:\n{low}  call void @ra_store(ptr %s, i32 %a, i32 {bytes}, i32 %site, {high})\n  ret void\n}}\n"
                );
            } else {
                let _ = write!(
                    out,
                    "  %d = load i{bits}, ptr %hp, align 1{memory}
  ret i{bits} %d
slow:
  call void @ra_load(ptr %s, i32 %a, i32 {bytes}, i32 %site)
  %vp = getelementptr i8, ptr %s, i64 {value}
  %e = load i{bits}, ptr %vp, align 8{core}
  ret i{bits} %e
}}
",
                    value = offsets.value
                );
            }
        }
    }
    out
}

/// The C beside the IR: the way in and out, the float unit's arithmetic, and the regions.
fn source(offsets: &Offsets, regions: &[Region]) -> String {
    let mut out = format!("// Generated by ras: code of a run on the Emotion Engine.\n#define CONTROL {}\n", offsets.control);
    let places = [("LEFT", offsets.left), ("STOPPED", offsets.stopped), ("PENDING", offsets.pending), ("PC", offsets.pc)];
    for (name, at) in places.into_iter().chain([("CHAIN", offsets.chain), ("STATUS", offsets.status)]) {
        let _ = writeln!(out, "#define {name} {at}");
    }
    out.push_str(&ARITHMETIC.replace("@way_out@", &offsets.way_out.to_string()));
    let mut words: Vec<u32> = Vec::new();
    for region in regions {
        let ranges = region.ranges();
        words.extend([region.entries.len() as u32, u32::from(region.floats()), ranges.len() as u32]);
        words.extend(&region.entries);
        for (start, code) in ranges {
            words.extend([start, code.len() as u32]);
            words.extend(code);
        }
        let name = function_name(u64::from(region.entry));
        let _ = writeln!(out, "void f_{:x}(void *core) __asm__(\"{name}\");", region.entry);
    }
    out.push_str("static void (*const functions[])(void *) = {");
    for region in regions {
        let _ = write!(out, " f_{:x},", region.entry);
    }
    out.push_str(" };\nstatic const uint32_t words[] = {");
    for (n, word) in words.iter().enumerate() {
        let _ = write!(out, "{}{word:#x},", if n % 12 == 0 { "\n    " } else { " " });
    }
    let _ = writeln!(
        out,
        "\n}};\n__declspec(dllexport) const ra_ee_t ra_ee = {{ ra_go_in, functions, {}, words, sizeof words / 4 }};",
        regions.len()
    );
    out
}

const ARITHMETIC: &str = r#"#include <math.h>
#include <stdint.h>
#include <string.h>

typedef struct ra_ee {
    void (*enter)(void *core, void (*code)(void *));
    void (*const *functions)(void *);
    uint64_t count;
    const uint32_t *words;
    uint64_t size;
} ra_ee_t;

// The code returns, or leaves from wherever it is: the way in keeps the registers a function
// keeps for its caller and where the stack was, and both ways out go through the same end. What
// the code needs is in the core: a function may go on in one of another library.
void ra_go_in(void *core, void (*code)(void *));
__asm__(
    ".text\n"
    ".globl ra_go_in\n"
    "ra_go_in:\n"
    "pushq %rbx\n"
    "pushq %rbp\n"
    "pushq %rdi\n"
    "pushq %rsi\n"
    "pushq %r12\n"
    "pushq %r13\n"
    "pushq %r14\n"
    "pushq %r15\n"
    "subq $200, %rsp\n"
    "movaps %xmm6, 32(%rsp)\n"
    "movaps %xmm7, 48(%rsp)\n"
    "movaps %xmm8, 64(%rsp)\n"
    "movaps %xmm9, 80(%rsp)\n"
    "movaps %xmm10, 96(%rsp)\n"
    "movaps %xmm11, 112(%rsp)\n"
    "movaps %xmm12, 128(%rsp)\n"
    "movaps %xmm13, 144(%rsp)\n"
    "movaps %xmm14, 160(%rsp)\n"
    "movaps %xmm15, 176(%rsp)\n"
    "movq %rsp, @way_out@(%rcx)\n"
    "callq ra_run\n"
    "ra_back:\n"
    "movaps 32(%rsp), %xmm6\n"
    "movaps 48(%rsp), %xmm7\n"
    "movaps 64(%rsp), %xmm8\n"
    "movaps 80(%rsp), %xmm9\n"
    "movaps 96(%rsp), %xmm10\n"
    "movaps 112(%rsp), %xmm11\n"
    "movaps 128(%rsp), %xmm12\n"
    "movaps 144(%rsp), %xmm13\n"
    "movaps 160(%rsp), %xmm14\n"
    "movaps 176(%rsp), %xmm15\n"
    "addq $200, %rsp\n"
    "popq %r15\n"
    "popq %r14\n"
    "popq %r13\n"
    "popq %r12\n"
    "popq %rsi\n"
    "popq %rdi\n"
    "popq %rbp\n"
    "popq %rbx\n"
    "retq\n"
    ".globl ra_leave\n"
    "ra_leave:\n"
    "movq @way_out@(%rcx), %rsp\n"
    "jmp ra_back\n"
);
// From one function into the next, until the run has its turn or has to look.
#define AT(type, offset) (*(type *)((char *)core + (offset)))
typedef struct slot { uint32_t entry, needs; void (*code)(void *); void *enter; } slot_t;
__attribute__((used)) void ra_run(void *core, void (*code)(void *)) {
    for (;;) {
        code(core);
        if (AT(int32_t, LEFT) <= 0 || AT(uint32_t, STOPPED) | AT(uint32_t, PENDING)) return;
        uint32_t pc = AT(uint32_t, PC);
        const slot_t *slot = &AT(const slot_t *, CHAIN)[pc / 4 % 65536];
        if (slot->entry != pc || slot->needs & ~AT(uint32_t, STATUS)) return;
        code = slot->code;
    }
}

// The float unit's numbers: no infinity and no NaN, a denormal is zero, a result is cut off.
#define SIGN 0x80000000u
#define LARGEST 0x7fffffffu
#define OVERFLOWS (1u << 15)
#define UNDERFLOWS (1u << 14)
#define DIVIDES (1u << 16)
#define INVALID (1u << 17)
static inline int zero(uint32_t v) { return !(v & 0x7f800000u); }
static inline double widen(uint32_t v) {
    uint64_t bits = (uint64_t)(v >> 31) << 63;
    if (!zero(v)) bits |= ((uint64_t)(v >> 23 & 0xff) + 1023 - 127) << 52 | (uint64_t)(v & 0x7fffff) << 29;
    double d;
    memcpy(&d, &bits, 8);
    return d;
}
static inline uint32_t narrow(double d, uint32_t *flags) {
    uint64_t bits;
    memcpy(&bits, &d, 8);
    uint32_t sign = (uint32_t)(bits >> 63) << 31;
    int exponent = (int)(bits >> 52 & 0x7ff) - 1023 + 127;
    if (d == 0) return sign;
    if (exponent > 255) { *flags |= OVERFLOWS | 1u << 4; return sign | LARGEST; }
    if (exponent <= 0) { *flags |= UNDERFLOWS | 1u << 3; return sign; }
    return sign | (uint32_t)exponent << 23 | ((uint32_t)(bits >> 29) & 0x7fffff);
}
static inline uint32_t flagged(void *core, double d) {
    AT(uint32_t, CONTROL) &= ~(OVERFLOWS | UNDERFLOWS);
    return narrow(d, &AT(uint32_t, CONTROL));
}
uint32_t ra_f32_ftz_add(void *core, uint32_t a, uint32_t b) {
    double x = widen(a), y = widen(b);
    int apart = (int)(a >> 23 & 0xff) - (int)(b >> 23 & 0xff);
    if ((apart > 25 || apart < -25) && !zero(a) && !zero(b)) return flagged(core, fabs(x) > fabs(y) ? x : y);
    return flagged(core, x + y);
}
uint32_t ra_f32_ftz_sub(void *core, uint32_t a, uint32_t b) { return ra_f32_ftz_add(core, a, b ^ SIGN); }
uint32_t ra_f32_ftz_mul(void *core, uint32_t a, uint32_t b) { return flagged(core, widen(a) * widen(b)); }
uint32_t ra_f32_ftz_div(void *core, uint32_t a, uint32_t b) {
    uint32_t none = 0;
    AT(uint32_t, CONTROL) &= ~(DIVIDES | INVALID);
    if (zero(b)) {
        AT(uint32_t, CONTROL) |= zero(a) ? INVALID | 1u << 6 : DIVIDES | 1u << 5;
        return ((a ^ b) & SIGN) | LARGEST;
    }
    return narrow(widen(a) / widen(b), &none);
}
static inline void rooted(void *core, uint32_t b) {
    AT(uint32_t, CONTROL) &= ~(DIVIDES | INVALID);
    if (b >> 31 && !zero(b)) AT(uint32_t, CONTROL) |= INVALID | 1u << 6;
}
uint32_t ra_f32_ftz_sqrt(void *core, uint32_t b) {
    uint32_t none = 0;
    rooted(core, b);
    return narrow(sqrt(fabs(widen(b))), &none);
}
uint32_t ra_f32_ftz_rsqrt(void *core, uint32_t a, uint32_t b) {
    uint32_t none = 0;
    rooted(core, b);
    if (zero(b)) {
        AT(uint32_t, CONTROL) |= DIVIDES | 1u << 5;
        return ((a ^ b) & SIGN) | LARGEST;
    }
    return narrow(widen(a) / sqrt(fabs(widen(b))), &none);
}
uint32_t ra_f32_ftz_cvt_s_w(void *core, uint32_t a) {
    uint32_t none = 0;
    return narrow((double)(int32_t)a, &none);
}
uint32_t ra_f32_ftz_cvt_w_s(void *core, uint32_t a) {
    double d = widen(a);
    return d >= 2147483647.0 ? 0x7fffffffu : d <= -2147483648.0 ? SIGN : (uint32_t)(int32_t)d;
}

"#;
