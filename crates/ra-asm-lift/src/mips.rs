//! The MIPS semantics: one instruction word of MIPS I to IV becomes IR over the [`Machine`] state.
//!
//! The state holds `$0..$31` at 64 bits, MIPS III's width: a 32-bit operation reads the low
//! half of its operands and writes its result sign-extended, as the machine does, so a 64-bit
//! operation of MIPS III sees the same registers. `$0` reads as the constant zero and a write to
//! it is dropped. `hi` and `lo` are scalar fields of the state, the FPU's eight condition codes
//! are its flag bytes and its registers the vector slots: under o32 (`Status.FR = 0`) a single is
//! the low word of its slot and a double the even register and the odd one after it, under n32
//! (`Status.FR = 1`) a double is the low half of its own slot.
//!
//! A branch's delay slot is the instruction after it in the block, as the builder places it: the
//! branch's condition, its target and its link are taken from the registers before the slot runs,
//! then the slot runs, then control leaves; a likely branch's slot that shares the block runs on
//! the taken path only. The words are read in the image's order; a big-endian program's memory
//! keeps its order and every load and store swaps its bytes, so the registers hold the values the
//! machine sees and `lwl`/`lwr`/`swl`/`swr` merge from the word's other end. The arithmetic and the
//! conversions to an integer that round by the FCSR take its default mode, to nearest. Every
//! encoding outside the subset (the coprocessor 0 of a processor other than the VR4300, `COP1X`, the doubleword unaligned accesses,
//! the conditional traps on an immediate, a branch in a delay slot) traps with its address.
//!
//! A `PlayStation` program runs on the R3000: no FPU, so a COP1 word traps with its address, and the
//! GTE as coprocessor 2, whose registers are a field of the state that `mfc2`, `mtc2`, `cfc2`,
//! `ctc2`, `lwc2` and `swc2` move, and whose commands are calls on `ra_gte_<op>`. A jump to the
//! BIOS's `A0`, `B0` or `C0` entry with the function's number in `t1`, both constants of the block,
//! is a call on the function the table names.
//!
//! A `PlayStation 2` program runs on the R5900, whose registers are 128 bits: every instruction
//! of MIPS III writes the low 64 as above and leaves the upper 64, a field of their own in the
//! state, as they are. `lq` and `sq` move the whole register; `mult` and `madd` also write `lo`
//! to `rd`, and their forms ending in `1` work on the second pair, `hi1` and `lo1`, the upper
//! halves of `hi` and `lo`; the multimedia instructions are vector IR on the register's words,
//! halfwords or bytes. Its FPU has singles only and is not IEEE's: no infinity, denormals as
//! zeros, every result rounded toward zero, so its arithmetic and its conversions are calls on
//! the runtime's `ra_f32_ftz_*` on the registers' bits, and its accumulator, which the
//! multiply-adds keep, is a field of the state. The VU0 macro instructions of coprocessor 2 trap
//! with their address. A `syscall` with the EE kernel's number in `v1`, a constant of the block,
//! is a call on the function the kernel's table names, `ra_ee_<name>`.
//!
//! A PSP program runs on the Allegrex, MIPS II with the `SPECIAL` and `SPECIAL3` forms of
//! MIPS32 release 2 (`ext`, `ins`, `seb`, `seh`, `wsbh`, `bitrev`, the rotates) and its own
//! (`min`, `max`, `clz`, `clo`, `madd`, `msub`) in the encodings MIPS III gives its doubleword
//! operations, which it lacks. Its VFPU's 128 singles are a field of the state, and an operation
//! on them is vector IR on its lanes, which the `vpfx` prefixes before it select, negate, clamp
//! or mask; an operation whose hardware result is not IEEE's (the dot products, the
//! transcendentals, the reciprocals) traps with its address. An import's stub, the
//! `jr $ra` over the `syscall` the kernel writes when it loads the module, is the call on the
//! import its NID names.
//!
//! A Nintendo 64 program runs on the VR4300, MIPS III with the FPU's 64-bit registers
//! (`Status.FR = 1`, as libdragon starts it): coprocessor 0's registers are a global the moves
//! read and write, the TLB maps every address as itself, and `cache`, like `sync`, has nothing to
//! do in a port's memory.
#![allow(clippy::many_single_char_names)]

use std::collections::{HashMap, HashSet};

use ra_asm_analysis::{Block, Function, Terminator as T};
use ra_asm_arch::Instr;
use ra_asm_ir::{BinOp, BlockId, Callee, Cast, FCond, FnType, FunctionBuilder, ICond, Inst, Operand, Terminator, Type, ValueId};
use ra_asm_pe::Image;

use crate::raise::prototypes::{BiosCall, ee_syscall, psx_bios};
use crate::state::{Isa, MIPS_ACC, MIPS_FCSR, MIPS_HI, MIPS_LO, Machine, N64_COP0, PSX_GP};
use crate::x86::trap;
use crate::{Lifted, function_name};

/// `ra`, the register a call links through.
const RA: u8 = 31;
/// `v1`, where an EE kernel call takes the function's number.
const V1: u8 = 3;
/// `t1`, where a BIOS call takes the function's number.
const T1: u8 = 9;
/// `gp`, the small-data pointer.
const GP: u8 = 28;
/// `sp`, the stack pointer.
const SP: u8 = 29;
/// `fp`, a frame's base where a function keeps one.
const FP: u8 = 30;
/// The VR4300's `Count`, coprocessor 0's register 9.
const COUNT: u8 = 9;
/// Coprocessor 0's status register.
const STATUS: u8 = 12;
/// Coprocessor 0's register of the address an address error was taken for.
const BAD_VADDR: u8 = 8;
/// The ticks of `Count` between two reads of it: a loop that polls it runs some eight
/// instructions, a cycle each, and `Count` ticks every other cycle.
const COUNT_STEP: i64 = 4;

/// Lifts one function.
pub fn lift_function(image: &Image, lifted: &mut Lifted, f: &Function) -> ra_asm_ir::Function {
    lift(image, lifted, f, None)
}

/// Lifts code of a whole PlayStation 2 that runs over the interpreter of its processor: what the
/// lift does not cover, and what is the machine's to do, is a call of `ra_interpret(state, address)`.
/// The code runs `away` past where the image has it.
pub(crate) fn lift_region(image: &Image, lifted: &mut Lifted, f: &Function, away: u64) -> ra_asm_ir::Function {
    lift(image, lifted, f, Some(away))
}

fn lift(image: &Image, lifted: &mut Lifted, f: &Function, interpreted: Option<u64>) -> ra_asm_ir::Function {
    let name = function_name(f.entry);
    let mut b = FunctionBuilder::new(&name, FnType::new(Type::Void, vec![Type::Ptr]), &["state"]);
    b.set_address(f.entry);
    if f.noreturn {
        b.add_attr("noreturn");
    }
    let state = b.param(0);
    let mut blocks = HashMap::new();
    // A function whose own code branches back to its first instruction: the function's first
    // block is one nothing branches to, which goes on into the block the instruction starts.
    if f.blocks.iter().any(|blk| blk.terminator.successors().contains(&f.entry)) {
        let entered = b.block("entered");
        let first = b.block(&format!("b_{:x}", f.entry));
        b.terminate(entered, Terminator::Br(first));
        blocks.insert(f.entry, first);
    } else {
        blocks.insert(f.entry, b.block(&format!("b_{:x}", f.entry)));
    }
    for blk in &f.blocks {
        if blk.start != f.entry {
            blocks.insert(blk.start, b.block(&format!("b_{:x}", blk.start)));
        }
    }
    let (x87, isa) = (lifted.x87, lifted.isa);
    let r3000 = image.platform() == Some("psx");
    let allegrex = image.platform() == Some("psp");
    let r5900 = image.platform() == Some("ps2");
    let mut uppers = held_uppers(image, f);
    // A `PlayStation 2` program sets `$gp` once, where it starts, to what its header says: every
    // other function has its small data at a constant address.
    if r5900
        && interpreted.is_none()
        && let Some(gp) = image.global_pointer
        && !f.blocks.iter().flat_map(|b| &b.instrs).any(|i| image.u32(i.address).is_ok_and(|w| may_write(Word(w)).contains(&GP)))
    {
        uppers.insert(GP, gp as u32);
    }
    let mut lifter = Lifter {
        m: Machine { b: &mut b, state, bits: 32, x87, isa },
        image,
        lifted,
        blocks,
        cond: None,
        jump_target: None,
        jump_direct: None,
        consts: HashMap::new(),
        upper: HashSet::new(),
        uppers,
        base: None,
        base_value: None,
        indexed: HashMap::new(),
        base_index: None,
        ends: HashMap::new(),
        single_predecessor: single_predecessors(f),
        r3000,
        kernel: r3000 && image.psx_kernel(),
        slot_of: None,
        slot_edge: None,
        whole: false,
        allegrex,
        r5900,
        interpreted,
        vr4300: image.platform() == Some("n64"),
        big: image.big_endian(),
        prefix: [None; 3],
    };
    // A PSP import's stub holds the `syscall` the kernel writes only once it loads the module, an
    // IOP one the jump the loader writes over its `jr $ra`.
    let modular = allegrex || image.platform() == Some("iop");
    let import = image.imports.iter().find(|i| modular && i.iat_va == f.entry).and_then(|i| i.name.clone());
    if let Some(import) = import {
        let block = lifter.blocks[&f.entry];
        lifter.import_call(block, &import);
        lifter.m.b.terminate(block, Terminator::Ret(None));
    } else {
        for blk in &f.blocks {
            lifter.lift_block(blk);
        }
    }
    let mut built = b.finish();
    // A function that never returns has no `ret` to come back through.
    if f.noreturn {
        for block in &mut built.blocks {
            if let Terminator::Ret(_) = block.terminator {
                block.terminator = Terminator::Unreachable;
            }
        }
    }
    built
}

/// The registers `f` writes once, by a `lui`, with the upper half it sets, which every block the
/// write reaches holds wherever the compiler hoisted it, as the upper half of the addresses a
/// loop completes: the callee-saved ones (`s0` to `s7`, `s8`), which a callee keeps, and in a
/// function that calls nothing the temporaries no caller hands it (`at`, `v0`, `v1`, `t0` to
/// `t7`, `t8`). The reload of the caller's value from the stack before a return is no write its
/// blocks read.
fn held_uppers(image: &Image, f: &Function) -> HashMap<u8, u32> {
    let callee_saved = |r: u8| matches!(r, 16..=23 | 30);
    let mut writes: HashMap<u8, Option<u32>> = HashMap::new();
    let mut leaf = true;
    for i in f.blocks.iter().flat_map(|b| &b.instrs) {
        let Ok(word) = image.u32(i.address) else { continue };
        let w = Word(word);
        // `jal`, `jalr`, the linking branches and `syscall` leave the temporaries changed.
        if w.op() == 3 || (w.op() == 1 && w.rt() & 16 != 0) || (w.op() == 0 && matches!(w.funct(), 9 | 0xc)) {
            leaf = false;
        }
        let restore = matches!(w.op(), 35 | 55) && w.rs() == SP;
        for r in may_write(w) {
            if r == 0 || (restore && callee_saved(r)) {
                continue;
            }
            let upper = (w.op() == 15).then_some((w.0 & 0xffff) << 16);
            writes.entry(r).and_modify(|v| *v = None).or_insert(upper);
        }
    }
    let held = |r: u8| callee_saved(r) || (leaf && matches!(r, 1..=3 | 8..=15 | 24));
    writes.into_iter().filter_map(|(r, v)| Some((r, v?))).filter(|&(r, _)| held(r)).collect()
}

/// The upper halves of addresses a block holds at its end: the registers built on a `lui` with
/// their constants, and the sums of a half and an index.
#[derive(Clone, Default)]
struct Halves {
    consts: HashMap<u8, u32>,
    indexed: HashMap<u8, (u32, ValueId)>,
}

/// The one block each block of `f` is reached from, for the blocks other than the entry that are
/// reached from exactly one.
fn single_predecessors(f: &Function) -> HashMap<u64, u64> {
    let mut predecessors: HashMap<u64, Vec<u64>> = HashMap::new();
    for blk in &f.blocks {
        for to in blk.terminator.successors() {
            predecessors.entry(to).or_default().push(blk.start);
        }
    }
    predecessors.into_iter().filter(|(to, from)| *to != f.entry && from.len() == 1).map(|(to, from)| (to, from[0])).collect()
}

/// The blocks of a likely branch: `from` asks and goes on to `slot`, which `end` ends unless it
/// left on its own, or to `next`, where both meet for what the branch itself does.
struct SlotEdge {
    from: BlockId,
    slot: BlockId,
    end: Option<BlockId>,
    next: BlockId,
}

/// Whether the branch `w` leaves the registers as the block had them, its slot run: it links
/// nothing and its slot runs on both ways (no likely branch).
fn keeps_registers(w: Word) -> bool {
    match w.op() {
        2 | 4..=7 => true,
        0 => w.funct() == 8,
        1 => w.rt() < 2,
        17 => (w.0 >> 17) & 1 == 0,
        _ => false,
    }
}

/// The low half of a pair of merging instructions, `a` and the one after it, that together load or
/// store the whole of one word at an address that need not be aligned: `ldl rt, 7(b); ldr rt, 0(b)`,
/// the words of 32 bits (`lwl`, `lwr`), the stores, and each the other way around.
fn merging_pair(a: Word, b: Word) -> Option<Word> {
    let (left, right) = if matches!(a.op(), 26 | 34 | 42 | 44) { (a, b) } else { (b, a) };
    let apart = match (left.op(), right.op()) {
        (26, 27) | (44, 45) => 7,
        (34, 38) | (42, 46) => 3,
        _ => return None,
    };
    let one = left.rs() == right.rs() && left.rt() == right.rt() && left.simm() == right.simm() + apart;
    // A load of its own base has another address after the first half.
    let base = matches!(right.op(), 27 | 38) && right.rs() == right.rt();
    (one && !base).then_some(right)
}

/// The most instructions after an R3000 load that [`overlap`] looks at: more than the slowest
/// region's load adds to its instruction.
const OVERLAP_MOST: u32 = 16;

/// How many of the instructions after the R3000 load `load` run while it takes its time, the
/// word `k` instructions after it being `after(k)`: the processor stalls for what is left of the
/// load at the first that reads or writes the loaded register or that accesses memory itself, so
/// the ones before it hide as many of the load's cycles, but for the load's delay slot: the load
/// lands at the slot's end, and only the instructions after it run beside what is left. A branch
/// or a jump ends them too, as an instruction the processor does more than compute with (a system
/// call, an exception's return) does: a loop that loads and branches back measures each load at
/// its whole time (`cpu/access-time`). A load of a coprocessor's register has none. The lifted
/// code and the processor's run count alike by this one count.
pub(crate) fn overlap(load: u32, mut after: impl FnMut(u32) -> Option<u32>) -> u8 {
    let loaded = Word(load);
    if !matches!(loaded.op(), 32..=38) || loaded.rt() == 0 {
        return 0;
    }
    let mut n: u8 = 0;
    for k in 1..=OVERLAP_MOST {
        match after(k) {
            Some(w) if beside(Word(w), loaded.rt()) => n += 1,
            _ => break,
        }
    }
    n.saturating_sub(1)
}

/// Whether the R3000 runs `w` while a load of the general register `loaded` takes its time: an
/// instruction that computes on registers or moves a coprocessor's register, and neither reads
/// nor writes `loaded` (never `$0`, which pads the registers an instruction names).
fn beside(w: Word, loaded: u8) -> bool {
    let (rs, rt, rd) = (w.rs(), w.rt(), w.rd());
    let registers = match w.op() {
        0 => match w.funct() {
            0 | 2 | 3 => [rt, rd, 0],
            4 | 6 | 7 | 32..=39 | 42 | 43 => [rs, rt, rd],
            17 | 19 => [rs, 0, 0],
            16 | 18 => [rd, 0, 0],
            24..=27 => [rs, rt, 0],
            _ => return false,
        },
        8..=14 => [rs, rt, 0],
        15 => [rt, 0, 0],
        16 | 18 => match rs {
            0 | 2 | 4 | 6 => [rt, 0, 0],
            16..=31 if w.op() == 18 => [0; 3],
            _ => return false,
        },
        _ => return false,
    };
    !registers.contains(&loaded)
}

/// The general registers `w` may write, `$0` for none: every one a word of the class can write,
/// so a function-wide count misses none.
fn may_write(w: Word) -> [u8; 2] {
    match w.op() {
        0 => [w.rd(), 0],
        1 if w.rt() & 16 != 0 => [RA, 0],
        3 => [RA, 0],
        // A coprocessor's registers have the same fields: only a move from it writes a general one.
        17 if w.rs() > 3 => [0, 0],
        18 if w.rs() > 15 => [0, 0],
        1 | 2 | 4..=7 | 20..=23 | 40..=47 | 49..=51 | 53 | 54 | 57 | 58 | 61..=63 => [0, 0],
        8..=19 | 24..=27 | 30 | 32..=39 | 48 | 52 | 55 | 56 | 60 => [w.rt(), 0],
        _ => [w.rt(), w.rd()],
    }
}

/// The fields of an instruction word.
#[derive(Debug, Clone, Copy)]
struct Word(u32);

impl Word {
    fn op(self) -> u32 {
        self.0 >> 26
    }

    fn rs(self) -> u8 {
        ((self.0 >> 21) & 31) as u8
    }

    fn rt(self) -> u8 {
        ((self.0 >> 16) & 31) as u8
    }

    fn rd(self) -> u8 {
        ((self.0 >> 11) & 31) as u8
    }

    fn sa(self) -> u8 {
        ((self.0 >> 6) & 31) as u8
    }

    fn funct(self) -> u32 {
        self.0 & 63
    }

    /// The 16-bit immediate, sign-extended.
    fn simm(self) -> i64 {
        i64::from(self.0 as u16 as i16)
    }

    /// The 16-bit immediate, zero-extended.
    fn uimm(self) -> i64 {
        i64::from(self.0 & 0xffff)
    }

    /// The condition code a `bc1`, a `movf` or a `movt` reads.
    fn branch_cc(self) -> i64 {
        i64::from((self.0 >> 18) & 7)
    }

    /// Whether a `bc1`, a `movt` or a `movt.fmt` tests the condition code for true.
    fn tests_true(self) -> bool {
        (self.0 >> 16) & 1 == 1
    }

    /// Whether the word is a branch or a jump: an instruction with a delay slot.
    fn is_branch(self) -> bool {
        match self.op() {
            0 => matches!(self.funct(), 8 | 9),
            1 => matches!(self.rt(), 0..=3 | 16..=19),
            2..=7 | 20..=23 => true,
            17 => self.rs() == 8,
            _ => false,
        }
    }
}

/// Where a branch calls, once its slot has run.
#[derive(Clone, Copy)]
enum Call {
    Direct(u64),
    Register(ValueId),
}

struct Lifter<'a, 'b> {
    m: Machine<'b>,
    image: &'a Image,
    lifted: &'a mut Lifted,
    blocks: HashMap<u64, BlockId>,
    /// The condition of the conditional branch that ends the current block.
    cond: Option<ValueId>,
    /// The target of the jump through a register that ends the current block, as a 64-bit address.
    jump_target: Option<ValueId>,
    /// The target of the `j` that ends the current block.
    jump_direct: Option<u64>,
    /// The registers the block has set to a constant so far, at 32 bits: where a BIOS call's
    /// entry and number come from.
    consts: HashMap<u8, u32>,
    /// The registers of [`Self::consts`] whose constant is built on a `lui`: the upper half of an
    /// address, which an `addiu`, an `ori` or a memory access completes with its lower half.
    upper: HashSet<u8>,
    /// The registers the function sets once, by a `lui`, that no call changes: every block holds
    /// them, see [`held_uppers`].
    uppers: HashMap<u8, u32>,
    /// The constant the base register of the word being lifted held before the word, when it is
    /// built on a `lui`.
    base: Option<u32>,
    /// The constant the base register of the word being lifted held before the word, however it
    /// was built: an access on it whose address is aligned needs no check of it.
    base_value: Option<u32>,
    /// The registers the block set by an `addu` of an upper half and an index, as a table's
    /// element is reached: the half and the index's value.
    indexed: HashMap<u8, (u32, ValueId)>,
    /// The [`Self::indexed`] entry of the base register of the word being lifted, before the word.
    base_index: Option<(u32, ValueId)>,
    /// The halves each block lifted so far ended with, by its start, when it ends in no call.
    ends: HashMap<u64, Halves>,
    /// The one block each block is reached from, for the blocks reached from one.
    single_predecessor: HashMap<u64, u64>,
    /// A `PlayStation` program: the R3000, with the GTE and no FPU.
    r3000: bool,
    /// A `PlayStation`'s own ROM: the kernel itself, which takes its exceptions at its vector
    /// and reaches its tables by the jumps a program makes, with nothing to answer for it.
    kernel: bool,
    /// The branch whose delay slot the instruction being lifted is in, when it is in one.
    slot_of: Option<u64>,
    /// The blocks of the likely branch lifted last, whose slot shares its block.
    slot_edge: Option<SlotEdge>,
    /// The merging instruction being lifted stands for its pair ([`merging_pair`]).
    whole: bool,
    /// A PSP program: the Allegrex, whose own `SPECIAL` and `SPECIAL3` forms replace MIPS III's.
    allegrex: bool,
    /// A `PlayStation 2` program: the R5900, with its 128-bit registers and multimedia
    /// instructions.
    r5900: bool,
    /// The code runs over an interpreter, which runs the instructions the lift does not, so far
    /// past where the image has it.
    interpreted: Option<u64>,
    /// A Nintendo 64 program: the VR4300, with its coprocessor 0 and `cache`.
    vr4300: bool,
    /// A big-endian program, whose memory keeps its order: every load and store swaps its bytes.
    big: bool,
    /// The VFPU prefixes set and not yet taken, `vpfxs`, `vpfxt` and `vpfxd`: each its word's
    /// low 24 bits and its address. The next vector operation takes them.
    prefix: [Option<(u32, u64)>; 3],
}

impl Lifter<'_, '_> {
    fn warn(&mut self, text: String) {
        self.lifted.warnings.push(text);
    }

    fn word(&self, address: u64) -> Option<Word> {
        self.image.u32(address.wrapping_sub(self.interpreted.unwrap_or(0))).ok().map(Word)
    }

    /// A load of `ty` from guest memory: a big-endian program's bytes are swapped into the host's
    /// order, so a register holds the value the machine sees.
    fn guest_load(&mut self, block: BlockId, ty: Type, addr: impl Into<Operand>, hint: &str) -> ValueId {
        let v = self.m.load(block, ty.clone(), addr, hint);
        self.swap(block, ty, v)
    }

    /// A store of `ty` to guest memory, in the program's order as [`Self::guest_load`] reads it.
    fn guest_store(&mut self, block: BlockId, ty: Type, v: ValueId, addr: impl Into<Operand>) {
        let v = self.swap(block, ty.clone(), v);
        self.m.store(block, ty, v, addr);
    }

    /// `v` with its bytes reversed in a big-endian program, as is in a little-endian one: the swap
    /// between the program's order and the host's goes both ways.
    fn swap(&mut self, block: BlockId, ty: Type, v: ValueId) -> ValueId {
        match ty {
            Type::Int(bits @ (16 | 32 | 64)) if self.big => {
                self.m.intrinsic(block, &format!("llvm.bswap.i{bits}"), ty.clone(), vec![(ty, v.into())], "be")
            }
            _ => v,
        }
    }

    fn fr64(&self) -> bool {
        self.m.isa == Isa::MipsN32
    }

    // region Blocks

    fn lift_block(&mut self, blk: &Block) {
        let mut block = self.blocks[&blk.start];
        self.m.b.set_block_address(block, blk.start);
        self.cond = None;
        self.jump_target = None;
        self.jump_direct = None;
        // A block reached from one other, by no call, starts with the halves that one ended with.
        let halves = self.single_predecessor.get(&blk.start).and_then(|p| self.ends.get(p)).cloned().unwrap_or_default();
        self.upper = halves.consts.keys().copied().collect();
        self.consts = halves.consts;
        self.indexed = halves.indexed;
        self.prefix = [None; 3];
        // The halves the block's last branch left, when it ends in one.
        let mut branched: Option<Option<Halves>> = None;
        let mut n = 0;
        while let Some(i) = blk.instrs.get(n) {
            if self.m.b.has_terminator(block) {
                break;
            }
            self.m.b.address = Some(i.address);
            let Some(w) = self.word(i.address) else {
                self.m.trap(block, i.address, trap::INVALID);
                break;
            };
            n += 1;
            if w.is_branch() {
                if self.vfpu_pending(block) {
                    break;
                }
                let slot = blk.instrs.get(n).filter(|s| s.address == i.address.wrapping_add(4));
                if slot.is_some() {
                    n += 1;
                }
                block = self.lift_branch(block, w, i.address, slot);
                branched = Some(keeps_registers(w).then(|| self.halves()));
                // A callee leaves no register as the block knew it.
                self.consts.clear();
                self.upper.clear();
                self.indexed.clear();
            } else {
                let next = blk.instrs.get(n).filter(|s| s.address == i.address.wrapping_add(4)).and_then(|s| self.word(s.address));
                if self.r5900
                    && self.interpreted.is_none()
                    && let Some(low) = next.and_then(|next| merging_pair(w, next))
                {
                    n += 1;
                    self.whole = true;
                    block = self.lift_instr(block, low, i.address);
                    self.whole = false;
                } else {
                    block = self.lift_instr(block, w, i.address);
                }
                branched = None;
            }
        }
        if let Some(end) = branched.unwrap_or_else(|| Some(self.halves())) {
            self.ends.insert(blk.start, end);
        }
        if self.m.b.has_terminator(block) || self.vfpu_pending(block) {
            return;
        }
        let last = blk.instrs.last().map_or(blk.start, |i| i.address);
        self.m.b.address = Some(last);
        match &blk.terminator {
            T::FallThrough(t) | T::Jump(t) => self.branch(block, *t),
            T::CondJump { taken, fallthrough } => {
                let Some(cond) = self.cond else {
                    self.warn(format!("{last:#x}: a conditional branch with no condition"));
                    self.m.trap(block, last, trap::INVALID);
                    return;
                };
                // A likely branch goes on from its slot to where it is taken, and past both where it
                // is not. Asked again after the slot, a path that ran no slot and still took the
                // branch read `$f0` after a call as it was before, and made a float its result.
                if let Some(edge) = self.slot_edge.take()
                    && edge.next == block
                    && self.m.b.take_back(block)
                {
                    let then = self.target_block(*taken);
                    let els = self.target_block(*fallthrough);
                    if let Some(end) = edge.end {
                        self.m.b.terminate(end, Terminator::Br(then));
                    }
                    self.m.b.terminate(edge.from, Terminator::CondBr { cond: cond.into(), then: edge.slot, els });
                    return;
                }
                let then = self.target_block(*taken);
                let els = self.target_block(*fallthrough);
                self.m.b.terminate(block, Terminator::CondBr { cond: cond.into(), then, els });
            }
            T::Switch { targets, .. } => {
                let default = self.m.b.block("switch.bad");
                let Some(target) = self.jump_target else {
                    self.m.trap(default, last, trap::BAD_SWITCH);
                    self.warn(format!("{last:#x}: a switch with no computed target"));
                    self.m.trap(block, last, trap::INVALID);
                    return;
                };
                if self.r3000 {
                    // An address the table the analysis read does not hold is still where the
                    // program goes: the run's processor takes the rest of the function from it.
                    self.runtime_call(default, target);
                    self.m.b.terminate(default, Terminator::Ret(None));
                } else {
                    self.m.trap(default, last, trap::BAD_SWITCH);
                }
                let cases = targets.iter().filter_map(|t| self.blocks.get(t).map(|b| (i128::from(*t), *b))).collect();
                self.m.b.terminate(block, Terminator::Switch { ty: Type::I64, value: target.into(), default, cases });
            }
            T::IndirectJump => {
                let Some(target) = self.jump_target else {
                    // A `j` to an address that holds no code of the image (a kernel's entry
                    // in RAM): the code there is the run's, called as the function it is.
                    match self.jump_direct {
                        Some(target) if self.r3000 => {
                            self.runtime_call(block, target as i64);
                            self.m.b.terminate(block, Terminator::Ret(None));
                        }
                        _ => self.give_up(block, last),
                    }
                    return;
                };
                // Over a kernel, a jump with `rfe` in its slot is the return of an exception's
                // handler: to the code the exception was taken in, or to another thread's.
                if self.kernel && self.word(last).is_some_and(|w| w.0 == 0x4200_0010) {
                    let args = vec![(Type::Ptr, self.m.state.into()), (Type::I64, target.into())];
                    self.m.b.call(block, crate::state::psx_return_type(), Callee::Direct(crate::state::PSX_RETURN.into()), args, "");
                    self.m.b.terminate(block, Terminator::Ret(None));
                    return;
                }
                // Over a kernel, a jump the analysis did not resolve is the run's to place: a
                // tail call through a pointer, or a jump into the middle of a function whose
                // frame is still open (a jump buffer's, a switch of contexts), which no call is.
                if self.kernel {
                    let args = vec![(Type::Ptr, self.m.state.into()), (Type::I64, target.into())];
                    self.m.b.call(block, crate::state::psx_return_type(), Callee::Direct(crate::state::PSX_JUMP.into()), args, "");
                    self.m.b.terminate(block, Terminator::Ret(None));
                    return;
                }
                // A jump the analysis did not resolve: most often a tail call through a pointer.
                self.runtime_call(block, target);
                self.m.b.terminate(block, Terminator::Ret(None));
            }
            T::TailCall(t) => {
                // The run has one the lift was not to make.
                if self.past_a_blank(last, *t) || (self.r3000 && !self.lifted.functions.contains_key(t)) {
                    self.runtime_call(block, *t as i64);
                } else {
                    self.call_lifted(block, *t);
                }
                self.m.b.terminate(block, Terminator::Ret(None));
            }
            T::ImportTailCall(import) => {
                self.warn(format!("{last:#x}: a tail call of the import {import}, which the MIPS lift does not bind"));
                self.m.trap(block, last, trap::INVALID);
            }
            T::NoReturnCall(_) | T::NoReturnImportCall(_) => self.m.b.terminate(block, Terminator::Unreachable),
            T::Return => self.m.b.terminate(block, Terminator::Ret(None)),
            T::Trap => self.m.trap(block, last, trap::UD2),
            T::Halt => self.m.trap(block, last, trap::HLT),
            // The bytes after the last instruction the analysis read are none it reads.
            T::Invalid => self.give_up(block, blk.instrs.last().map_or(blk.start, Instr::end)),
        }
    }

    /// Where the lift cannot go on at `address`: a trap. A `PlayStation` program's run has the
    /// processor itself for the code no function covers (a branch in a delay slot, a word the
    /// analysis does not read), so there the rest of the function from `address` is that code's:
    /// called as a function is, and returned from when it returns.
    fn give_up(&mut self, block: BlockId, address: u64) {
        if self.r3000 {
            self.runtime_call(block, address as i64);
            self.m.b.terminate(block, Terminator::Ret(None));
        } else {
            self.m.trap(block, address, trap::INVALID);
        }
    }

    fn branch(&mut self, block: BlockId, target: u64) {
        let to = self.target_block(target);
        self.m.b.terminate(block, Terminator::Br(to));
    }

    /// The block for a target inside the function, or a new block that tail-calls it.
    fn target_block(&mut self, target: u64) -> BlockId {
        if let Some(&b) = self.blocks.get(&target) {
            return b;
        }
        let b = self.m.b.block(&format!("tail_{target:x}"));
        // The slot of the branch here has run: a thread switched away from in the block goes on
        // at the target, not at the slot, from where the processor would go past the branch.
        if self.r3000 {
            self.m.b.set_block_address(b, target);
        }
        if self.lifted.functions.contains_key(&target) {
            self.call_lifted(b, target);
            self.m.b.terminate(b, Terminator::Ret(None));
        } else {
            self.give_up(b, target);
        }
        b
    }

    /// A branch or a jump and its delay slot: the condition, the target and the link from the
    /// registers before the slot, the slot, then the call a linking one makes. Where control
    /// goes after is the block's terminator.
    fn lift_branch(&mut self, block: BlockId, w: Word, ip: u64, slot: Option<&Instr>) -> BlockId {
        let (rs, rt) = (w.rs(), w.rt());
        let relative = ip.wrapping_add(4).wrapping_add((w.simm() << 2) as u64) & 0xffff_ffff;
        let bios = self.bios_entry(w, ip);
        let (mut cond, mut likely, mut link, mut call, mut jump) = (None, false, None, None, None);
        match w.op() {
            0 => {
                let target = self.reg32(block, rs);
                let wide = self.m.b.cast(block, Cast::ZExt, Type::I32, target, Type::I64, "target");
                if w.funct() == 9 {
                    link = Some(w.rd());
                    call = Some(Call::Register(wide));
                } else {
                    jump = Some(wide);
                }
            }
            1 if rt & 16 == 0 => {
                let a = self.reg64(block, rs);
                let cc = if rt & 1 == 0 { ICond::Slt } else { ICond::Sge };
                cond = Some(self.m.b.icmp(block, cc, Type::I64, a, 0i64, "cond"));
                likely = rt & 2 != 0;
            }
            // `bal`: the unconditional `bgezal $0`.
            1 if rt == 17 && rs == 0 => {
                link = Some(RA);
                call = Some(Call::Direct(relative));
            }
            2 => self.jump_direct = Some((ip.wrapping_add(4) & 0xf000_0000) | (u64::from(w.0 & 0x03ff_ffff) << 2)),
            3 => {
                link = Some(RA);
                call = Some(Call::Direct((ip.wrapping_add(4) & 0xf000_0000) | (u64::from(w.0 & 0x03ff_ffff) << 2)));
            }
            4..=7 | 20..=23 => {
                let a = self.reg64(block, rs);
                let c = match w.op() & 0xf {
                    4 | 5 => {
                        let b = self.reg64(block, rt);
                        let cc = if w.op() & 1 == 0 { ICond::Eq } else { ICond::Ne };
                        self.m.b.icmp(block, cc, Type::I64, a, b, "cond")
                    }
                    6 => self.m.b.icmp(block, ICond::Sle, Type::I64, a, 0i64, "cond"),
                    _ => self.m.b.icmp(block, ICond::Sgt, Type::I64, a, 0i64, "cond"),
                };
                cond = Some(c);
                likely = w.op() >= 20;
            }
            17 if !self.r3000 => {
                let f = self.fcc(block, w.branch_cc());
                cond = Some(if w.tests_true() { f } else { self.m.b.bin(block, BinOp::Xor, Type::I1, f, 1i64, "cond") });
                likely = (w.0 >> 17) & 1 == 1;
            }
            _ => return self.unsupported(block, w, ip),
        }
        if let Some(r) = link {
            self.set64(block, r, i64::from(ip.wrapping_add(8) as u32 as i32));
        }
        match slot {
            Some(s) => {
                let Some(sw) = self.word(s.address).filter(|sw| !sw.is_branch()) else {
                    self.warn(format!("{:#x}: a branch in the delay slot of the branch at {ip:#x}", s.address));
                    self.give_up(block, ip);
                    return block;
                };
                self.m.b.address = Some(s.address);
                self.slot_of = Some(ip);
                if let (true, Some(c)) = (likely, cond) {
                    let then = self.m.b.block(&format!("slot_{:x}", s.address));
                    let end = self.lift_instr(then, sw, s.address);
                    self.slot_of = None;
                    self.m.b.address = Some(s.address);
                    let next = self.m.b.block(&format!("taken_{ip:x}"));
                    self.m.b.terminate(block, Terminator::CondBr { cond: c.into(), then, els: next });
                    let ends = !self.vfpu_pending(end) && !self.m.b.has_terminator(end);
                    if ends {
                        self.m.b.terminate(end, Terminator::Br(next));
                    }
                    self.slot_edge = Some(SlotEdge { from: block, slot: then, end: ends.then_some(end), next });
                    return self.after_slot(next, ip, cond, jump, call);
                }
                let made = self.m.b.block_count();
                let end = self.lift_instr(block, sw, s.address);
                self.slot_of = None;
                // The slot's own blocks (the check of its address) start before it runs: the
                // code goes on from there at the branch, as the processor's `EPC` has it.
                if self.r3000 {
                    for n in made..self.m.b.block_count() {
                        self.m.b.set_block_address(BlockId(n), ip);
                    }
                }
                if self.vfpu_pending(end) {
                    return end;
                }
                if let Some(entry) = bios {
                    // `j` and `jr` leave for the BIOS, which returns to the caller's `ra`.
                    let tail = w.op() == 2 || (w.op() == 0 && w.funct() == 8);
                    return self.bios_call(end, entry, tail, ip);
                }
                self.after_slot(end, ip, cond, jump, call)
            }
            // A likely branch's slot lies on its taken edge.
            None if likely => self.after_slot(block, ip, cond, jump, call),
            None => {
                self.warn(format!("{ip:#x}: a branch whose delay slot is not in its block"));
                self.give_up(block, ip);
                block
            }
        }
    }

    fn after_slot(&mut self, block: BlockId, ip: u64, cond: Option<ValueId>, jump: Option<ValueId>, call: Option<Call>) -> BlockId {
        if self.m.b.has_terminator(block) {
            return block;
        }
        self.m.b.address = Some(ip);
        self.cond = cond;
        self.jump_target = jump;
        match call {
            Some(Call::Direct(t)) if self.lifted.functions.contains_key(&t) && !self.leaves_its_caller(t) && !self.past_a_blank(ip, t) => {
                self.call_lifted(block, t);
            }
            Some(Call::Direct(t)) => self.runtime_call(block, t as i64),
            Some(Call::Register(target)) => self.runtime_call(block, target),
            None => {}
        }
        block
    }

    // endregion

    // region Calls

    /// The BIOS entry (`0xa0`, `0xb0`, `0xc0`, in any of the address space's mirrors) a jump or a
    /// call of a `PlayStation` program goes to: a `j` or `jal` that names it, or a `jr` or `jalr`
    /// through a register the block set to it.
    fn bios_entry(&self, w: Word, ip: u64) -> Option<u64> {
        if !self.r3000 || self.kernel {
            return None;
        }
        let target = match w.op() {
            0 => u64::from(*self.consts.get(&w.rs())?),
            2 | 3 => (ip.wrapping_add(4) & 0xf000_0000) | (u64::from(w.0 & 0x03ff_ffff) << 2),
            _ => return None,
        };
        let entry = target & 0x1fff_ffff;
        matches!(entry, 0xa0 | 0xb0 | 0xc0).then_some(entry)
    }

    /// A call on the BIOS, once the jump's slot has run: the function the number in `t1` names in
    /// the table of `entry`, on its arguments from `a0` and with its result in `v0`; after a jump
    /// to the entry (`tail`) the function returns to its caller. A number the block does not set,
    /// or one the table does not name, traps.
    fn bios_call(&mut self, block: BlockId, entry: u64, tail: bool, ip: u64) -> BlockId {
        if self.m.b.has_terminator(block) {
            return block;
        }
        self.m.b.address = Some(ip);
        let number = self.consts.get(&T1).copied();
        let Some(call) = number.and_then(|n| psx_bios(entry, u64::from(n))) else {
            let held = number.map_or_else(|| "no constant".to_owned(), |n| format!("{n:#x}"));
            self.warn(format!("{ip:#x}: a BIOS call through {entry:#x} with {held} in t1, which the table does not name"));
            // The run's processor makes the jump with the number `t1` holds then.
            self.give_up(block, ip);
            return block;
        };
        self.bios_function(block, call);
        if tail {
            self.m.b.terminate(block, Terminator::Ret(None));
        }
        block
    }

    /// `v0 = ra_bios_<name>(a0, ...)`, its result a word as the BIOS leaves it.
    fn bios_function(&mut self, block: BlockId, call: BiosCall) {
        let mut args: Vec<(Type, Operand)> = (0..call.registers()).map(|i| (Type::I64, self.reg64(block, 4 + i).into())).collect();
        if call.params > call.registers() {
            args.push((Type::I64, self.reg64(block, SP).into()));
        }
        // `setjmp` saves the caller's registers, which are the state's: its second argument is
        // where the state is, not `a1`.
        if call.name == crate::raise::prototypes::PSX_SETJMP {
            let state = self.m.b.cast(block, Cast::PtrToInt, Type::Ptr, self.m.state, Type::I64, "state");
            args[1] = (Type::I64, state.into());
        }
        if let Some(r) = self.m.b.call(block, call.fn_type(), Callee::Direct(call.symbol()), args, call.name) {
            let word = self.m.b.cast(block, Cast::Trunc, Type::I64, r, Type::I32, "v0.w");
            self.set32(block, 2, word);
        }
    }

    /// A `syscall` of a `PlayStation 2` program: a call on the EE kernel's function its number in
    /// `v1` names, which the block set, on its arguments from `a0` (and `t0` past `a3`), with its
    /// result in `v0`. A number the block does not set, or one the table does not name, traps.
    fn ee_syscall(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let number = self.consts.get(&V1).copied().map(u32::cast_signed);
        let Some(call) = number.and_then(ee_syscall) else {
            // One the program put there itself (`SetSyscall`), or a number the run decides: by its
            // number, on every argument register a function of the kernel reads.
            if self.interpreted.is_some() {
                self.m.unsupported(block, ip, u64::from(w.0));
                return block;
            }
            let mut args = vec![(Type::I32, Operand::Int(i128::from(w.0)))];
            args.extend([V1, 4, 5, 6, 7, 8].into_iter().map(|r| (Type::I64, self.reg64(block, r).into())));
            let callee = Callee::Direct(format!("{}syscall", crate::state::R5900_WORD));
            let ty = crate::state::r5900_word_type("syscall").expect("a word's function");
            let answer = self.m.b.call(block, ty, callee, args, "syscall").expect("a value");
            self.set64(block, 2, answer);
            return block;
        };
        let args: Vec<(Type, Operand)> = (0..call.params).map(|i| (Type::I64, self.reg64(block, 4 + i).into())).collect();
        if let Some(r) = self.m.b.call(block, call.fn_type(), Callee::Direct(call.symbol()), args, call.name) {
            if call.returns == 64 {
                self.set64(block, 2, r);
            } else {
                let word = self.m.b.cast(block, Cast::Trunc, Type::I64, r, Type::I32, "v0.w");
                self.set32(block, 2, word);
            }
        }
        block
    }

    /// Follows the constants of the block through `w`: `lui`, and `addiu` and `ori` on `$0` or on
    /// a register the block holds; a register any other word writes leaves the table. A constant
    /// built on a `lui`, or on a register the function sets once by one, is marked as the upper
    /// half of an address.
    fn track(&mut self, w: Word) {
        let (rs, rt) = (w.rs(), w.rt());
        let known = |consts: &HashMap<u8, u32>, r: u8| if r == 0 { Some(0) } else { consts.get(&r).or(self.uppers.get(&r)).copied() };
        let constant = match w.op() {
            9 => known(&self.consts, rs).map(|v| v.wrapping_add(w.simm() as u32)),
            13 => known(&self.consts, rs).map(|v| v | w.uimm() as u32),
            15 => Some((w.0 & 0xffff) << 16),
            _ => None,
        };
        let on_upper = w.op() == 15 || self.is_upper(rs);
        let written = match w.op() {
            0 => Some(w.rd()),
            1 if rt & 16 != 0 => Some(RA),
            3 => Some(RA),
            31 if w.funct() == 0x20 => Some(w.rd()),
            8..=15 | 24..=27 | 31 | 32..=39 | 48 | 52 | 55 | 56 | 60 => Some(rt),
            16..=18 if rs < 4 => Some(rt),
            _ => None,
        };
        if let Some(r) = written {
            self.consts.remove(&r);
        }
        // An address is completed only on a half no word since may have changed.
        for r in may_write(w) {
            self.upper.remove(&r);
            self.indexed.remove(&r);
        }
        if let (Some(v), true) = (constant, rt != 0) {
            self.consts.insert(rt, v);
            if on_upper {
                self.upper.insert(rt);
            }
        }
    }

    /// The halves the block holds now.
    fn halves(&self) -> Halves {
        let consts = self.consts.iter().filter(|(r, _)| self.upper.contains(*r)).map(|(&r, &v)| (r, v)).collect();
        Halves { consts, indexed: self.indexed.clone() }
    }

    /// Whether register `r` holds a constant built on a `lui`.
    fn is_upper(&self, r: u8) -> bool {
        self.upper.contains(&r) || self.uppers.contains_key(&r)
    }

    /// The constant register `r` holds when it is built on a `lui`.
    fn upper_value(&self, r: u8) -> Option<u32> {
        if r == 0 || !self.is_upper(r) {
            return None;
        }
        self.consts.get(&r).or(self.uppers.get(&r)).copied()
    }

    /// A constant address as an operand, in standalone mode: the byte of the data global or the
    /// function it falls in, as the x86 lift names one.
    fn data_address(&self, address: u32) -> Option<Operand> {
        if !self.lifted.standalone {
            return None;
        }
        self.lifted.address_of(u64::from(address))
    }

    /// For an `addu` of a register built on a `lui` and another, in standalone mode: the upper
    /// half and the other's value before the word, which a memory access on the sum completes as
    /// an element of its data global.
    fn upper_sum(&mut self, block: BlockId, w: Word) -> Option<(u32, ValueId)> {
        if !self.lifted.standalone || w.op() != 0 || w.funct() != 0x21 || w.rd() == 0 {
            return None;
        }
        let (upper, other) = match (self.upper_value(w.rs()), self.upper_value(w.rt())) {
            (Some(upper), None) => (upper, w.rt()),
            (None, Some(upper)) => (upper, w.rs()),
            _ => return None,
        };
        Some((upper, self.reg32(block, other)))
    }

    /// Whether the function at `target` may return to another place than its call: one that takes
    /// `ra` from elsewhere than its stack before it returns, as a routine that saves where it is
    /// and goes back to its caller's caller does until it is called again, or a jump through a
    /// buffer. Over a kernel the run makes such a call and goes on where the function returned to.
    fn leaves_its_caller(&self, target: u64) -> bool {
        const LONGEST: u64 = 0x1000;
        if !self.kernel {
            return false;
        }
        for at in (target..target + 4 * LONGEST).step_by(4) {
            let Some(w) = self.word(at) else {
                return false;
            };
            // `lw ra, offset(base)`; the first `jr ra` ends the look.
            if w.op() == 0x23 && w.rt() == RA && !matches!(w.rs(), SP | FP) {
                return true;
            }
            if w.op() == 0 && w.funct() == 8 && w.rs() == RA {
                return false;
            }
        }
        false
    }

    /// Whether a sector or more of a `PlayStation` program's file is blank between `from` and
    /// `target`: room the program leaves for code it reads from its disc while it runs, so what
    /// is at `target` by then may not be what the file has there (blank, or a filler). The run
    /// makes such a call, which compares the RAM with the bytes the function was lifted from.
    fn past_a_blank(&self, from: u64, target: u64) -> bool {
        const SECTOR: usize = 0x800;
        let base = self.image.image_base();
        let (low, high) = (from.min(target), from.max(target));
        if !self.r3000 || low < base {
            return false;
        }
        // The blank a target is in counts too: a module's place starts at its first word.
        let bytes = self.image.mapped();
        let (low, high) = ((low - base) as usize, bytes.len().min((high - base) as usize + SECTOR));
        let between = bytes.get(low.next_multiple_of(SECTOR / 2)..high).unwrap_or(&[]);
        between.as_chunks::<{ SECTOR / 2 }>().0.windows(2).any(|half| half.as_flattened().iter().all(|&byte| byte == 0))
    }

    /// `call F_target(state)`.
    fn call_lifted(&mut self, block: BlockId, target: u64) {
        let name = function_name(target);
        self.m.b.call(block, FnType::new(Type::Void, vec![Type::Ptr]), Callee::Direct(name), vec![(Type::Ptr, self.m.state.into())], "");
    }

    /// Calls an import through its wrapper, `imp_<name>(ptr %state)`, which reads `a0..a3` and
    /// the stack past their home slots and leaves the result in `v0`: see [`import_wrapper`].
    fn import_call(&mut self, block: BlockId, import: &str) {
        let symbol = crate::x86::import_symbol(import);
        self.lifted.imports.insert(symbol.clone());
        self.lifted.wrappers.insert((symbol.clone(), 0, false));
        let wrapper = crate::import_wrapper_name(&symbol, false);
        self.m.b.call(block, FnType::new(Type::Void, vec![Type::Ptr]), Callee::Direct(wrapper), vec![(Type::Ptr, self.m.state.into())], "");
    }

    /// `call @ra_call(state, target)`: the runtime finds the lifted function at the address.
    fn runtime_call(&mut self, block: BlockId, target: impl Into<Operand>) {
        self.m.b.call(
            block,
            FnType::new(Type::Void, vec![Type::Ptr, Type::I64]),
            Callee::Direct("ra_call".into()),
            vec![(Type::Ptr, self.m.state.into()), (Type::I64, target.into())],
            "",
        );
    }

    // endregion

    // region Registers

    /// General register `n` at 64 bits; `$0` is zero.
    fn reg64(&mut self, block: BlockId, n: u8) -> ValueId {
        if n == 0 {
            return self.m.value_of(block, Type::I64, 0i64);
        }
        // The small-data pointer a program never changes is its value even where that reaches past
        // the sections: no caller hands it over, so nothing else would say what it is.
        if n == GP
            && self.r5900
            && self.lifted.standalone
            && let Some(&gp) = self.uppers.get(&GP)
        {
            return self.m.value_of(block, Type::I64, i64::from(gp as i32));
        }
        let p = self.gpr_ptr(block, n);
        self.m.b.load(block, Type::I64, p, self.m.gpr_name(u32::from(n)))
    }

    /// Where general register `n` lives: its field of the state, but for the R3000's `gp`, which
    /// is the [`PSX_GP`] global.
    fn gpr_ptr(&mut self, block: BlockId, n: u8) -> ValueId {
        if self.r3000 && n == GP {
            let gp = Operand::Address { global: PSX_GP.to_owned(), offset: 0 };
            return self.m.b.cast(block, Cast::IntToPtr, Type::I64, gp, Type::Ptr, "p.gp");
        }
        self.m.gpr_ptr(block, u32::from(n))
    }

    /// The low word of general register `n`, which a 32-bit operation reads.
    fn reg32(&mut self, block: BlockId, n: u8) -> ValueId {
        if n == 0 {
            return self.m.value_of(block, Type::I32, 0i64);
        }
        let whole = self.reg64(block, n);
        let name = format!("{}.w", self.m.gpr_name(u32::from(n)));
        self.m.b.cast(block, Cast::Trunc, Type::I64, whole, Type::I32, &name)
    }

    fn reg(&mut self, block: BlockId, n: u8, ty: &Type) -> ValueId {
        if *ty == Type::I32 { self.reg32(block, n) } else { self.reg64(block, n) }
    }

    /// Writes general register `n`; a write to `$0` is dropped.
    fn set64(&mut self, block: BlockId, n: u8, value: impl Into<Operand>) {
        if n == 0 {
            return;
        }
        let p = self.gpr_ptr(block, n);
        self.m.b.store(block, Type::I64, value, p);
    }

    /// Writes a 32-bit result, sign-extended into the register.
    fn set32(&mut self, block: BlockId, n: u8, value: impl Into<Operand>) {
        if n == 0 {
            return;
        }
        let name = format!("{}.x", self.m.gpr_name(u32::from(n)));
        let wide = self.m.b.cast(block, Cast::SExt, Type::I32, value, Type::I64, &name);
        self.set64(block, n, wide);
    }

    fn set(&mut self, block: BlockId, n: u8, ty: &Type, value: impl Into<Operand>) {
        if *ty == Type::I32 { self.set32(block, n, value) } else { self.set64(block, n, value) }
    }

    /// Writes `hi` or `lo`; a 32-bit value is sign-extended, as the 32-bit multiplies and divides
    /// leave it.
    fn set_field(&mut self, block: BlockId, index: u8, ty: &Type, value: impl Into<Operand>) {
        self.set(block, index, ty, value);
    }

    fn field(&mut self, block: BlockId, index: u8) -> ValueId {
        self.reg64(block, index)
    }

    /// The FPU's condition code `cc`.
    fn fcc(&mut self, block: BlockId, cc: i64) -> ValueId {
        let name = format!("fcc{cc}");
        let p = self.m.flag_ptr_at(block, cc, &name);
        let byte = self.m.b.load(block, Type::I8, p, &format!("{name}.b"));
        self.m.b.cast(block, Cast::Trunc, Type::I8, byte, Type::I1, &name)
    }

    fn set_fcc(&mut self, block: BlockId, cc: i64, value: impl Into<Operand>) {
        let name = format!("fcc{cc}");
        let p = self.m.flag_ptr_at(block, cc, &name);
        let byte = self.m.b.cast(block, Cast::ZExt, Type::I1, value, Type::I8, &format!("{name}.b"));
        self.m.b.store(block, Type::I8, byte, p);
    }

    /// The bits of FPU register `n` as a single (32) or a double (64).
    fn fpr(&mut self, block: BlockId, n: u8, double: bool) -> ValueId {
        if !double {
            return self.m.read_vreg(block, u32::from(n), Type::I32);
        }
        if self.fr64() {
            return self.m.read_vreg(block, u32::from(n), Type::I64);
        }
        let lo = self.m.read_vreg(block, u32::from(n & !1), Type::I32);
        let hi = self.m.read_vreg(block, u32::from(n | 1), Type::I32);
        let lo = self.m.b.cast(block, Cast::ZExt, Type::I32, lo, Type::I64, "lo");
        let hi = self.m.b.cast(block, Cast::ZExt, Type::I32, hi, Type::I64, "hi");
        let high = self.m.b.bin(block, BinOp::Shl, Type::I64, hi, 32i64, "high");
        self.m.b.bin(block, BinOp::Or, Type::I64, high, lo, &format!("f{n}.d"))
    }

    fn set_fpr(&mut self, block: BlockId, n: u8, double: bool, value: impl Into<Operand>) {
        if !double {
            self.m.write_vreg(block, u32::from(n), Type::I32, value, false);
        } else if self.fr64() {
            self.m.write_vreg(block, u32::from(n), Type::I64, value, false);
        } else {
            let value = self.m.value_of(block, Type::I64, value);
            let lo = self.m.b.cast(block, Cast::Trunc, Type::I64, value, Type::I32, "lo");
            let high = self.m.b.bin(block, BinOp::LShr, Type::I64, value, 32i64, "high");
            let hi = self.m.b.cast(block, Cast::Trunc, Type::I64, high, Type::I32, "hi");
            self.m.write_vreg(block, u32::from(n & !1), Type::I32, lo, false);
            self.m.write_vreg(block, u32::from(n | 1), Type::I32, hi, false);
        }
    }

    fn freg(&mut self, block: BlockId, n: u8, double: bool) -> ValueId {
        let (ity, fty) = float_types(double);
        let bits = self.fpr(block, n, double);
        self.m.b.cast(block, Cast::Bitcast, ity, bits, fty, &format!("f{n}"))
    }

    fn set_freg(&mut self, block: BlockId, n: u8, double: bool, value: impl Into<Operand>) {
        let (ity, fty) = float_types(double);
        let bits = self.m.b.cast(block, Cast::Bitcast, fty, value, ity, "bits");
        self.set_fpr(block, n, double, bits);
    }

    // endregion

    // region Instructions

    fn unsupported(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        if self.r5900 && self.interpreted.is_none() && self.by_the_processor(block, w) {
            return block;
        }
        self.warn(format!("{ip:#x}: the MIPS lift does not cover the word {:#010x}", w.0));
        if self.interpreted.is_some() && self.slot_of.is_none() {
            let args = vec![(Type::Ptr, self.m.state.into()), (Type::I64, (ip as i64).into())];
            let ty = FnType::new(Type::Void, vec![Type::Ptr, Type::I64]);
            self.m.b.call(block, ty, Callee::Direct("ra_interpret".into()), args, "");
        } else if self.r3000 && self.slot_of.is_none() {
            // The run's processor reads the word itself, and raises what the R3000 does.
            self.give_up(block, ip);
        } else {
            self.m.unsupported(block, ip, u64::from(w.0));
        }
        block
    }

    /// An R5900 instruction on what no program's own state holds (the system registers, the caches,
    /// the first vector unit), as a call that is given the word and what the word reads of the
    /// general registers, and answers what it writes there. The C of a program that goes back to
    /// its console runs the word itself. Whether `w` is one.
    fn by_the_processor(&mut self, block: BlockId, w: Word) -> bool {
        let (rt, rs) = (w.rt(), w.rs());
        let word = Operand::Int(i128::from(w.0));
        let call = |m: &mut Machine<'_>, name: &str, args: Vec<(Type, Operand)>| {
            let ty = crate::state::r5900_word_type(name).expect("a word's function");
            let args = std::iter::once((Type::I32, word.clone())).chain(args).collect();
            m.b.call(block, ty, Callee::Direct(format!("{}{name}", crate::state::R5900_WORD)), args, "word")
        };
        match (w.op(), rs) {
            // mfc0, cfc2.
            (16, 0) | (18, 2) => {
                let v = call(&mut self.m, "out", vec![]).expect("a value");
                self.set64(block, rt, v);
            }
            // qmfc2.
            (18, 1) => {
                let low = call(&mut self.m, "out", vec![]).expect("a value");
                let high = call(&mut self.m, "out_high", vec![]).expect("a value");
                self.set64(block, rt, low);
                self.set_upper(block, rt, high);
            }
            // mtc0, ctc2.
            (16, 4) | (18, 6) => {
                let v = self.reg64(block, rt);
                call(&mut self.m, "in", vec![(Type::I64, v.into())]);
            }
            // qmtc2.
            (18, 5) => {
                let (low, high) = (self.reg64(block, rt), self.upper(block, rt));
                call(&mut self.m, "in_quad", vec![(Type::I64, low.into()), (Type::I64, high.into())]);
            }
            // The operations on the TLB, `ei` and `di`, and the vector unit's own.
            (16, 16) if matches!(w.funct(), 1 | 2 | 6 | 8 | 0x38 | 0x39) => {
                call(&mut self.m, "run", vec![]);
            }
            (18, 16..) => {
                call(&mut self.m, "run", vec![]);
            }
            // cache, lqc2, sqc2.
            (47 | 54 | 62, _) => {
                let at = self.address(block, w);
                call(&mut self.m, "at", vec![(Type::I32, at.into())]);
            }
            _ => return false,
        }
        true
    }

    /// The same of the Allegrex: coprocessor 0, the interrupt switch, the debugger's registers, the
    /// caches, `sync` and `break`.
    fn system_word(&mut self, block: BlockId, w: Word) -> bool {
        let rt = w.rt();
        let name = match (w.op(), w.rs(), w.funct()) {
            // sync, break.
            (0, _, 13 | 15) => "run",
            // mfc0, cfc0; mtc0, ctc0; eret.
            (16, 0 | 2, _) => "out",
            (16, 4 | 6, _) => "in",
            (16, 16, _) => "run",
            // mfic, mfdr; mtic, mtdr; halt, dret.
            (28, 0, 0x24 | 0x3d) => "out",
            (28, 0, 0x26) | (28, 4, 0x3d) => "in",
            (28, 0, 0 | 0x3e) => "run",
            (47, ..) => "at",
            _ => return false,
        };
        let mut args = vec![(Type::I32, Operand::Int(i128::from(w.0)))];
        match name {
            "in" => args.push((Type::I32, self.reg32(block, rt).into())),
            "at" => args.push((Type::I32, self.address(block, w).into())),
            _ => {}
        }
        let ty = crate::state::allegrex_word_type(name).expect("a word's function");
        let got = self.m.b.call(block, ty, Callee::Direct(format!("{}{name}", crate::state::ALLEGREX_WORD)), args, "word");
        if let Some(got) = got {
            self.set32(block, rt, got);
        }
        true
    }

    /// A trap where `cond` holds; the lift goes on in the block where it does not.
    fn trap_if(&mut self, block: BlockId, cond: ValueId, ip: u64, code: u64) -> BlockId {
        let bad = self.m.b.block(&format!("trap_{ip:x}"));
        let ok = self.m.b.block(&format!("ok_{ip:x}"));
        self.m.b.terminate(block, Terminator::CondBr { cond: cond.into(), then: bad, els: ok });
        self.m.trap(bad, ip, code);
        ok
    }

    /// `a + b` (or `a - b`), whose signed overflow traps: the block after the check and the result.
    fn checked_sum(&mut self, block: BlockId, ty: &Type, a: ValueId, b: impl Into<Operand>, sub: bool, ip: u64) -> (BlockId, ValueId) {
        let ty = ty.clone();
        let b: Operand = b.into();
        let result = self.m.b.bin(block, if sub { BinOp::Sub } else { BinOp::Add }, ty.clone(), a, b.clone(), "sum");
        let x = self.m.b.bin(block, BinOp::Xor, ty.clone(), a, result, "ov.a");
        let y = if sub {
            self.m.b.bin(block, BinOp::Xor, ty.clone(), a, b, "ov.b")
        } else {
            self.m.b.bin(block, BinOp::Xor, ty.clone(), b, result, "ov.b")
        };
        let both = self.m.b.bin(block, BinOp::And, ty.clone(), x, y, "ov");
        let over = self.m.b.icmp(block, ICond::Slt, ty, both, 0i64, "overflow");
        if !self.kernel {
            return (self.trap_if(block, over, ip, trap::INT), result);
        }
        // Over a kernel the overflow is the processor's exception, and the sum is not written:
        // where the handler comes back, the rest of the function is the processor's.
        let bad = self.m.b.block(&format!("overflow_{ip:x}"));
        let ok = self.m.b.block(&format!("ok_{ip:x}"));
        self.m.b.terminate(block, Terminator::CondBr { cond: over.into(), then: bad, els: ok });
        self.exception(bad, 12, ip);
        self.give_up(bad, ip.wrapping_add(4));
        (ok, result)
    }

    /// The processor's exception `code` at the instruction at `ip`, over a kernel that takes it
    /// (`ra_psx_exception`): of an instruction in a delay slot the address is the branch's, and
    /// the code's ninth bit says so.
    fn exception(&mut self, block: BlockId, code: i64, ip: u64) {
        let (code, address) = match self.slot_of {
            Some(branch) => (code | 0x100, branch),
            None => (code, ip),
        };
        let args = vec![(Type::Ptr, self.m.state.into()), (Type::I64, code.into()), (Type::I64, (address as i64).into())];
        self.m.b.call(block, crate::state::psx_exception_type(), Callee::Direct(crate::state::PSX_EXCEPTION.into()), args, "");
    }

    /// Over a kernel, the R3000's check before an instruction of coprocessor `unit`: with the
    /// unit's bit of the status register's `CU` clear, the instruction raises coprocessor
    /// unusable with the unit's number in the cause, and the rest of the function is the
    /// processor's from the next instruction. The result is the block where the unit is usable.
    fn usable(&mut self, block: BlockId, unit: u8, ip: u64) -> BlockId {
        if !self.kernel {
            return block;
        }
        let p = self.cop0_ptr(block, STATUS);
        let status = self.m.b.load(block, Type::I64, p, "status");
        let bit = self.m.b.bin(block, BinOp::And, Type::I64, status, 1i64 << (28 + unit), "status.cu");
        let off = self.m.b.icmp(block, ICond::Eq, Type::I64, bit, 0i64, "unusable");
        let bad = self.m.b.block(&format!("unusable_{ip:x}"));
        let ok = self.m.b.block(&format!("usable_{ip:x}"));
        self.m.b.terminate(block, Terminator::CondBr { cond: off.into(), then: bad, els: ok });
        self.exception(bad, 0b1011 | (i64::from(unit) << 28), ip);
        self.give_up(bad, ip.wrapping_add(4));
        ok
    }

    /// The address a load or a store names: base plus the signed offset, at 32 bits. On a base
    /// built on a `lui`, the offset is the lower half of a constant address, which in standalone
    /// mode is its data global's.
    fn address(&mut self, block: BlockId, w: Word) -> ValueId {
        if let Some(at) = self.base.and_then(|upper| self.data_address(upper.wrapping_add(w.simm() as u32))) {
            return self.m.b.cast(block, Cast::Trunc, Type::I64, at, Type::I32, "addr");
        }
        if let Some((upper, index)) = self.base_index
            && let Some(at) = self.data_address(upper.wrapping_add(w.simm() as u32))
        {
            let at = self.m.b.cast(block, Cast::Trunc, Type::I64, at, Type::I32, "table");
            return self.m.b.bin(block, BinOp::Add, Type::I32, at, index, "addr");
        }
        let base = self.reg32(block, w.rs());
        self.m.b.bin(block, BinOp::Add, Type::I32, base, w.simm(), "addr")
    }

    /// The address of a base register the block set to a constant, plus `offset`: in standalone
    /// mode, the byte of the data global or the function it falls in, as the x86 lift names a
    /// constant address; `None` for a base the block does not know or an address outside them.
    fn constant_address(&mut self, block: BlockId, offset: i64) -> Option<ValueId> {
        if !self.lifted.standalone {
            return None;
        }
        let address = self.base?.wrapping_add(offset as u32);
        let op = self.lifted.address_of(u64::from(address))?;
        Some(self.m.value_of(block, Type::I32, op))
    }

    fn lift_instr(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let (rs, rt) = (w.rs(), w.rt());
        self.base = self.upper_value(rs);
        self.base_value = if rs == 0 { Some(0) } else { self.consts.get(&rs).or(self.uppers.get(&rs)).copied() };
        self.base_index = self.indexed.get(&rs).copied();
        let sum = self.upper_sum(block, w);
        self.track(w);
        if let Some(sum) = sum {
            self.indexed.insert(w.rd(), sum);
        }
        // `addiu` and `ori` completing an address: its data global's in standalone mode, a word
        // sign-extended as the `lui` under it left it, so it compares with the words built on it.
        if matches!(w.op(), 9 | 13)
            && let Some(at) = self.upper_value(rt).and_then(|v| self.data_address(v))
        {
            let at = self.m.b.cast(block, Cast::Trunc, Type::I64, at, Type::I32, "at");
            self.set32(block, rt, at);
            return block;
        }
        if self.interpreted.is_some() && ra_asm_platform::ps2::native::steps(w.0) {
            return self.unsupported(block, w, ip);
        }
        if self.whole {
            let ty = if matches!(w.op(), 27 | 45) { Type::I64 } else { Type::I32 };
            let addr = self.address(block, w);
            if matches!(w.op(), 27 | 38) {
                let v = self.m.load_part(block, ty.clone(), addr, "ua");
                self.set(block, rt, &ty, v);
            } else {
                let v = self.reg(block, rt, &ty);
                self.m.store_part(block, ty, v, addr);
            }
            return block;
        }
        if self.allegrex && self.image.own_words && self.system_word(block, w) {
            return block;
        }
        match w.op() {
            0 => return self.special(block, w, ip),
            // The traps on an immediate of MIPS II: tgei, tgeiu, tlti, tltiu, teqi, tnei.
            1 if matches!(w.rt(), 8..=12 | 14) && !self.r3000 => {
                let a = self.reg64(block, w.rs());
                let cc = [ICond::Sge, ICond::Uge, ICond::Slt, ICond::Ult, ICond::Eq, ICond::Ne, ICond::Ne][usize::from(w.rt() - 8)];
                let c = self.m.b.icmp(block, cc, Type::I64, a, w.simm(), "trap");
                return self.trap_if(block, c, ip, trap::INT);
            }
            // The R3000 has no FPU and no coprocessor 3, and coprocessor 0 has no loads and stores:
            // what those words do is the status register's to say, which the run's processor reads.
            // The other opcodes of the range are MIPS III's, which it lacks.
            17 | 19 | 48 | 49 | 51..=57 | 59..=63 if self.r3000 => return self.unsupported(block, w, ip),
            18 | 50 | 58 if self.r3000 => return self.cop2(block, w, ip),
            31 if self.allegrex => return self.special3(block, w, ip),
            // The Allegrex gives coprocessor 2, its loads and stores, and the doubleword opcodes
            // of MIPS III to the VFPU.
            18 | 24 | 25 | 27 | 50 | 52..=55 | 58 | 60..=63 if self.allegrex => return self.vfpu(block, w, ip),
            28 if self.r5900 => return self.mmi(block, w, ip),
            16 if self.vr4300 || self.r3000 => return self.cop0(block, w, ip),
            // cache: the port's memory has no cache to write back or invalidate.
            47 if self.vr4300 => {}
            17 if self.r5900 => return self.ee_cop1(block, w, ip),
            // The R5900's coprocessor 2 is VU0 in macro mode (`cop2`, `lqc2`, `sqc2`), and its
            // FPU has no doubles (`ldc1`, `sdc1`).
            18 | 53 | 54 | 61 | 62 if self.r5900 => return self.unsupported(block, w, ip),
            // lq, sq: the low four bits of the address are not used.
            30 | 31 if self.r5900 => {
                let addr = self.address(block, w);
                let aligned = self.m.b.bin(block, BinOp::And, Type::I32, addr, -16i64, "aligned");
                if w.op() == 30 {
                    let v = self.m.load(block, Type::I128, aligned, "lq");
                    self.set128(block, rt, v);
                } else {
                    let v = self.reg128(block, rt);
                    self.m.store(block, Type::I128, v, aligned);
                }
            }
            // ldl, ldr, sdl, sdr: the doubleword merges of MIPS III, which the Allegrex lacks.
            26 | 27 if !self.r3000 && !self.allegrex => {
                let addr = self.address(block, w);
                self.unaligned_load(block, addr, rt, w.op() == 26, &Type::I64);
            }
            44 | 45 if !self.r3000 && !self.allegrex => {
                let addr = self.address(block, w);
                self.unaligned_store(block, addr, rt, w.op() == 44, &Type::I64);
            }
            // addi, daddi: the signed add that traps on overflow.
            8 | 24 => {
                let ty = if w.op() == 8 { Type::I32 } else { Type::I64 };
                let a = self.reg(block, rs, &ty);
                let b = self.m.value_of(block, ty.clone(), w.simm());
                let (block, r) = self.checked_sum(block, &ty, a, b, false, ip);
                self.set(block, rt, &ty, r);
                return block;
            }
            9 | 25 => {
                let ty = if w.op() == 9 { Type::I32 } else { Type::I64 };
                let a = self.reg(block, rs, &ty);
                let r = self.m.b.bin(block, BinOp::Add, ty.clone(), a, w.simm(), "sum");
                self.set(block, rt, &ty, r);
            }
            10 | 11 => {
                let a = self.reg64(block, rs);
                let cc = if w.op() == 10 { ICond::Slt } else { ICond::Ult };
                let c = self.m.b.icmp(block, cc, Type::I64, a, w.simm(), "lt");
                let r = self.m.b.cast(block, Cast::ZExt, Type::I1, c, Type::I64, "set");
                self.set64(block, rt, r);
            }
            12..=14 => {
                let op = [BinOp::And, BinOp::Or, BinOp::Xor][(w.op() - 12) as usize];
                let a = self.reg64(block, rs);
                let r = self.m.b.bin(block, op, Type::I64, a, w.uimm(), "logic");
                self.set64(block, rt, r);
            }
            15 => self.set64(block, rt, i64::from(((w.0 & 0xffff) << 16) as i32)),
            17 => return self.cop1(block, w, ip),
            32..=39 | 48 | 52 | 55 => return self.load(block, w, ip),
            40 | 41 | 43 | 56 | 60 | 63 => {
                let ty = match w.op() {
                    40 => Type::I8,
                    41 => Type::I16,
                    43 | 56 => Type::I32,
                    _ => Type::I64,
                };
                let addr = self.address(block, w);
                let block = self.aligned(block, w, addr, &ty, true, ip);
                let v = self.reg64(block, rt);
                let v = self.m.trunc(block, Type::I64, v, ty.clone(), "st");
                self.guest_store(block, ty, v, addr);
                // sc, scd: one thread, so the conditional store always succeeds.
                if matches!(w.op(), 56 | 60) {
                    self.set64(block, rt, 1i64);
                }
                return block;
            }
            42 | 46 => {
                let addr = self.address(block, w);
                self.unaligned_store(block, addr, rt, w.op() == 42, &Type::I32);
            }
            49 | 53 => {
                let addr = self.address(block, w);
                let double = w.op() == 53;
                let v = self.guest_load(block, float_types(double).0, addr, "ld");
                self.set_fpr(block, rt, double, v);
            }
            57 | 61 => {
                let addr = self.address(block, w);
                let double = w.op() == 61;
                let v = self.fpr(block, rt, double);
                self.guest_store(block, float_types(double).0, v, addr);
            }
            // pref: a hint.
            51 => {}
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    /// Coprocessor 0 of the VR4300, its registers the [`N64_COP0`] global: `mfc0` and `dmfc0` read
    /// one, `mtc0` and `dmtc0` write it. `Count` runs at half the processor's clock, so a read of it
    /// moves it on by [`COUNT_STEP`], the time a loop that polls it takes, and a wait on it ends. The
    /// TLB maps every address as itself, so its operations change nothing, and `eret` leaves as
    /// the return its block ends in.
    fn cop0(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let (rt, rd) = (w.rt(), w.rd());
        match w.rs() {
            0 | 1 => {
                let p = self.cop0_ptr(block, rd);
                let mut v = self.m.b.load(block, Type::I64, p, "cop0");
                if rd == COUNT {
                    v = self.m.b.bin(block, BinOp::Add, Type::I64, v, COUNT_STEP, "count");
                    self.m.b.store(block, Type::I64, v, p);
                }
                if w.rs() == 0 {
                    let low = self.m.trunc(block, Type::I64, v, Type::I32, "cop0.w");
                    self.set32(block, rt, low);
                } else {
                    self.set64(block, rt, v);
                }
            }
            4 | 5 => {
                let v = if w.rs() == 4 {
                    let low = self.reg32(block, rt);
                    self.m.sext(block, Type::I32, low, Type::I64, "cop0.x")
                } else {
                    self.reg64(block, rt)
                };
                let p = self.cop0_ptr(block, rd);
                self.m.b.store(block, Type::I64, v, p);
                // What a write of the R3000's status changes is the machine's to see, in the
                // coprocessor's global, which every level keeps.
                if self.r3000 && rd == STATUS {
                    self.m.b.call(block, crate::state::psx_status_type(), Callee::Direct(crate::state::PSX_STATUS.into()), Vec::new(), "");
                }
            }
            // The R3000's `rfe`: the status register's mode stack pops, the two older pairs of its
            // six low bits moving down over the current pair.
            16 if self.r3000 && w.funct() == 0x10 => {
                let p = self.cop0_ptr(block, STATUS);
                let status = self.m.b.load(block, Type::I64, p, "status");
                let kept = self.m.b.bin(block, BinOp::And, Type::I64, status, !0xfi64, "status.kept");
                let older = self.m.b.bin(block, BinOp::LShr, Type::I64, status, 2i64, "status.older");
                let popped = self.m.b.bin(block, BinOp::And, Type::I64, older, 0xfi64, "status.popped");
                let status = self.m.b.bin(block, BinOp::Or, Type::I64, kept, popped, "status");
                self.m.b.store(block, Type::I64, status, p);
            }
            // tlbr, tlbwi, tlbwr, tlbp, eret.
            16 if matches!(w.funct(), 1 | 2 | 6 | 8 | 0x18) => {}
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    fn cop0_ptr(&mut self, block: BlockId, n: u8) -> ValueId {
        let at = Operand::Address { global: N64_COP0.to_owned(), offset: i64::from(n) * 8 };
        self.m.b.cast(block, Cast::IntToPtr, Type::I64, at, Type::Ptr, "p.cop0")
    }

    fn load(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        // What runs after a load in a delay slot is the branch's to say.
        if self.r3000 && self.slot_of.is_none() {
            let window = overlap(w.0, |k| self.word(ip.wrapping_add(4 * u64::from(k))).map(|w| w.0));
            if window != 0 {
                self.lifted.windows.insert(ip, window);
            }
        }
        let rt = w.rt();
        let addr = self.address(block, w);
        let (ty, signed) = match w.op() {
            32 => (Type::I8, true),
            36 => (Type::I8, false),
            33 => (Type::I16, true),
            37 => (Type::I16, false),
            35 | 48 => (Type::I32, true),
            39 => (Type::I32, false),
            52 | 55 => (Type::I64, true),
            op => {
                self.unaligned_load(block, addr, rt, op == 34, &Type::I32);
                return block;
            }
        };
        let block = self.aligned(block, w, addr, &ty, false, ip);
        let v = self.guest_load(block, ty.clone(), addr, "ld");
        let r = if signed { self.m.sext(block, ty, v, Type::I64, "ld.x") } else { self.m.zext(block, ty, v, Type::I64, "ld.x") };
        self.set64(block, rt, r);
        block
    }

    /// Over a kernel, the R3000's check of a load's or a store's address (`w`'s, `addr`) for a
    /// `ty` wide access: one that is no multiple of the width raises the address error, `AdES`
    /// for a store and `AdEL` for a load, with the address in `BadVaddr`, the access is not
    /// made, and the rest of the function is the processor's from the next instruction. An
    /// address the lift knows the constant of and finds aligned takes no check. The result is
    /// the block where the access is made.
    fn aligned(&mut self, block: BlockId, w: Word, addr: ValueId, ty: &Type, store: bool, ip: u64) -> BlockId {
        let mask = match ty {
            Type::Int(bits) if *bits > 8 => i64::from(*bits / 8) - 1,
            _ => return block,
        };
        if !self.kernel || self.base_value.is_some_and(|base| i64::from(base.wrapping_add(w.simm() as u32)) & mask == 0) {
            return block;
        }
        let low = self.m.b.bin(block, BinOp::And, Type::I32, addr, mask, "addr.low");
        let off = self.m.b.icmp(block, ICond::Ne, Type::I32, low, 0i64, "unaligned");
        let bad = self.m.b.block(&format!("unaligned_{ip:x}"));
        let ok = self.m.b.block(&format!("aligned_{ip:x}"));
        self.m.b.terminate(block, Terminator::CondBr { cond: off.into(), then: bad, els: ok });
        let at = self.m.sext(bad, Type::I32, addr, Type::I64, "badvaddr");
        let p = self.cop0_ptr(bad, BAD_VADDR);
        self.m.b.store(bad, Type::I64, at, p);
        self.exception(bad, if store { 5 } else { 4 }, ip);
        self.give_up(bad, ip.wrapping_add(4));
        ok
    }

    /// The offset of `addr` in its aligned word (`ty` wide) as a shift of `ty`, in bits, and the
    /// aligned address. A big-endian machine numbers the word's bytes from its high end, so its
    /// offset is counted from the other end: the merges below are then the little-endian ones over
    /// the word as [`Self::guest_load`] reads it.
    fn unaligned_parts(&mut self, block: BlockId, addr: ValueId, ty: &Type) -> (ValueId, ValueId) {
        let bytes: i64 = if *ty == Type::I32 { 4 } else { 8 };
        let k = self.m.b.bin(block, BinOp::And, Type::I32, addr, bytes - 1, "k");
        let k = if self.big { self.m.b.bin(block, BinOp::Xor, Type::I32, k, bytes - 1, "k.be") } else { k };
        let aligned = self.m.b.bin(block, BinOp::And, Type::I32, addr, -bytes, "aligned");
        let k = if bytes == 8 { self.m.b.cast(block, Cast::ZExt, Type::I32, k, Type::I64, "k.x") } else { k };
        (self.m.b.bin(block, BinOp::Shl, ty.clone(), k, 3i64, "bits"), aligned)
    }

    /// `lwl` (`left`) and `lwr` on a little-endian machine, or `ldl` and `ldr` at `ty` I64: the
    /// bytes of the aligned word from the address to its end become the register's high bytes,
    /// or from its start to the address its low bytes; the rest of the register stays.
    fn unaligned_load(&mut self, block: BlockId, addr: ValueId, rt: u8, left: bool, ty: &Type) {
        let top = if *ty == Type::I32 { 24i64 } else { 56 };
        let (bits, aligned) = self.unaligned_parts(block, addr, ty);
        let word = self.m.load_part(block, ty.clone(), aligned, "word");
        let word = self.swap(block, ty.clone(), word);
        let old = self.reg(block, rt, ty);
        let (part, keep) = if left {
            let s = self.m.b.bin(block, BinOp::Sub, ty.clone(), top, bits, "s");
            let part = self.m.b.bin(block, BinOp::Shl, ty.clone(), word, s, "part");
            let one = self.m.b.bin(block, BinOp::Shl, ty.clone(), 1i64, s, "one");
            (part, self.m.b.bin(block, BinOp::Sub, ty.clone(), one, 1i64, "keep"))
        } else {
            let part = self.m.b.bin(block, BinOp::LShr, ty.clone(), word, bits, "part");
            let mask = self.m.b.bin(block, BinOp::LShr, ty.clone(), -1i64, bits, "mask");
            (part, self.m.b.bin(block, BinOp::Xor, ty.clone(), mask, -1i64, "keep"))
        };
        let kept = self.m.b.bin(block, BinOp::And, ty.clone(), old, keep, "kept");
        let merged = self.m.b.bin(block, BinOp::Or, ty.clone(), part, kept, "merged");
        if self.r5900 && !left && *ty == Type::I32 {
            // The R5900 extends only a whole word: of a part, the register's upper word stays.
            let old = self.reg(block, rt, &Type::I64);
            let upper = self.m.b.bin(block, BinOp::And, Type::I64, old, !0xffff_ffffi64, "upper");
            let low = self.m.b.cast(block, Cast::ZExt, Type::I32, merged, Type::I64, "low");
            let part = self.m.b.bin(block, BinOp::Or, Type::I64, upper, low, "part.x");
            let whole = self.m.b.cast(block, Cast::SExt, Type::I32, merged, Type::I64, "whole.x");
            let aligned = self.m.b.icmp(block, ICond::Eq, Type::I32, bits, 0i64, "whole");
            let value = self.m.b.select(block, aligned, Type::I64, whole, part, "loaded");
            self.set(block, rt, &Type::I64, value);
            return;
        }
        self.set(block, rt, ty, merged);
    }

    /// `swl` (`left`) and `swr` on a little-endian machine, or `sdl` and `sdr` at `ty` I64: the
    /// register's high bytes go to the aligned word from its start to the address, or its low
    /// bytes from the address to its end.
    fn unaligned_store(&mut self, block: BlockId, addr: ValueId, rt: u8, left: bool, ty: &Type) {
        let top = if *ty == Type::I32 { 24i64 } else { 56 };
        let (bits, aligned) = self.unaligned_parts(block, addr, ty);
        let word = self.guest_load(block, ty.clone(), aligned, "word");
        let value = self.reg(block, rt, ty);
        let (part, keep) = if left {
            let s = self.m.b.bin(block, BinOp::Sub, ty.clone(), top, bits, "s");
            let part = self.m.b.bin(block, BinOp::LShr, ty.clone(), value, s, "part");
            let mask = self.m.b.bin(block, BinOp::LShr, ty.clone(), -1i64, s, "mask");
            (part, self.m.b.bin(block, BinOp::Xor, ty.clone(), mask, -1i64, "keep"))
        } else {
            let part = self.m.b.bin(block, BinOp::Shl, ty.clone(), value, bits, "part");
            let one = self.m.b.bin(block, BinOp::Shl, ty.clone(), 1i64, bits, "one");
            (part, self.m.b.bin(block, BinOp::Sub, ty.clone(), one, 1i64, "keep"))
        };
        let kept = self.m.b.bin(block, BinOp::And, ty.clone(), word, keep, "kept");
        let merged = self.m.b.bin(block, BinOp::Or, ty.clone(), part, kept, "merged");
        self.guest_store(block, ty.clone(), merged, aligned);
    }

    /// The `SPECIAL` opcode: the register-to-register operations.
    fn special(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let (rs, rt, rd, sa) = (w.rs(), w.rt(), w.rd(), w.sa());
        let funct = w.funct();
        let shift_op = || [BinOp::Shl, BinOp::Shl, BinOp::LShr, BinOp::AShr][(funct & 3) as usize];
        match funct {
            // rotr, rotrv, of the Allegrex and MIPS32 release 2: `srl` with `rs` (or `srlv` with
            // `sa`) at one.
            2 | 6 if self.allegrex && (if funct == 2 { rs } else { sa }) == 1 => {
                let v = self.reg32(block, rt);
                let amount: Operand = if funct == 2 { i64::from(sa).into() } else { self.reg_masked(block, rs, Type::I32, 31).into() };
                let r = self.m.intrinsic(
                    block,
                    "llvm.fshr.i32",
                    Type::I32,
                    vec![(Type::I32, v.into()), (Type::I32, v.into()), (Type::I32, amount)],
                    "rotr",
                );
                self.set32(block, rd, r);
            }
            // The other values of those fields are reserved.
            2 | 6 if self.allegrex && (if funct == 2 { rs } else { sa }) != 0 => return self.unsupported(block, w, ip),
            // clz, clo: the leading zeros, or ones, of the word; 32 for a word of none.
            22 | 23 if self.allegrex => {
                let mut v = self.reg32(block, rs);
                if funct == 23 {
                    v = self.m.b.bin(block, BinOp::Xor, Type::I32, v, -1i64, "ones");
                }
                let r = self.m.intrinsic(block, "llvm.ctlz.i32", Type::I32, vec![(Type::I32, v.into()), (Type::I1, 0i64.into())], "count");
                self.set32(block, rd, r);
            }
            // madd, maddu, msub, msubu: the 64-bit product of the words added to `hi:lo`, or
            // taken from it.
            28 | 29 | 46 | 47 if self.allegrex => self.multiply_accumulate(block, rs, rt, funct & 1 == 0, funct >= 46),
            // max, min: of the signed words.
            44 | 45 if self.allegrex => {
                let a = self.reg32(block, rs);
                let b = self.reg32(block, rt);
                let cc = if funct == 44 { ICond::Sgt } else { ICond::Slt };
                let c = self.m.b.icmp(block, cc, Type::I32, a, b, "pick");
                let r = self.m.select(block, c, Type::I32, a, b, if funct == 44 { "max" } else { "min" });
                self.set32(block, rd, r);
            }
            // The rest of MIPS III's doubleword functions are no Allegrex instruction.
            20 | 30 | 31 | 56..=63 if self.allegrex => return self.unsupported(block, w, ip),
            0 | 2 | 3 | 4 | 6 | 7 => {
                let v = self.reg32(block, rt);
                let amount: Operand = if funct < 4 { i64::from(sa).into() } else { self.reg_masked(block, rs, Type::I32, 31).into() };
                let r = self.m.b.bin(block, shift_op(), Type::I32, v, amount, "shift");
                self.set32(block, rd, r);
            }
            20 | 22 | 23 | 56 | 58 | 59 | 60 | 62 | 63 => {
                let v = self.reg64(block, rt);
                let amount: Operand = match funct {
                    20..=23 => self.reg_masked(block, rs, Type::I64, 63).into(),
                    56..=59 => i64::from(sa).into(),
                    _ => (i64::from(sa) + 32).into(),
                };
                let r = self.m.b.bin(block, shift_op(), Type::I64, v, amount, "shift");
                self.set64(block, rd, r);
            }
            // movf, movt: on an FPU condition code.
            1 => {
                let f = self.fcc(block, w.branch_cc());
                let c = if w.tests_true() { f } else { self.m.b.bin(block, BinOp::Xor, Type::I1, f, 1i64, "not") };
                self.move_if(block, c, rs, rd);
            }
            10 | 11 => {
                let t = self.reg64(block, rt);
                let cc = if funct == 10 { ICond::Eq } else { ICond::Ne };
                let c = self.m.b.icmp(block, cc, Type::I64, t, 0i64, "c");
                self.move_if(block, c, rs, rd);
            }
            // The EE kernel's calls take their number in `v1`: no o32 Linux call.
            12 if self.r5900 => return self.ee_syscall(block, w, ip),
            // The kernel itself takes `syscall` and `break` as the exceptions they are.
            12 | 13 if self.kernel => self.exception(block, if funct == 12 { 8 } else { 9 }, ip),
            // The PlayStation's kernel takes the call's function in `a0`.
            12 if self.r3000 => self.bios_function(block, crate::raise::prototypes::psx_syscall()),
            // The R5900 has no doubleword multiply or divide.
            28..=31 if self.r5900 => return self.unsupported(block, w, ip),
            // syscall, by o32 Linux: the number in `v0`, the arguments from `a0`; the result in
            // `v0` and the error flag in `a3`, which a failure sets with the error number in `v0`.
            12 => {
                let args: Vec<(Type, Operand)> = [2, 4, 5, 6, 7].iter().map(|&n| (Type::I64, self.reg64(block, n).into())).collect();
                let raw = self
                    .m
                    .b
                    .call(block, crate::state::syscall_type(), Callee::Direct("ra_syscall".into()), args, "sys")
                    .expect("an i64 result");
                let failed = self.m.b.icmp(block, ICond::Uge, Type::I64, raw, -4095i64, "sys.failed");
                let magnitude = self.m.b.bin(block, BinOp::Sub, Type::I64, 0i64, raw, "sys.errno");
                let v0 = self.m.b.select(block, failed, Type::I64, magnitude, raw, "sys.v0");
                let a3 = self.m.b.cast(block, Cast::ZExt, Type::I1, failed, Type::I64, "sys.a3");
                self.set64(block, 2, v0);
                self.set64(block, 7, a3);
            }
            13 => {
                self.m.trap(block, ip, trap::INT3);
                return block;
            }
            // sync: one thread sees its memory in order.
            15 => {}
            16 | 18 => {
                let v = self.field(block, if funct == 16 { MIPS_HI } else { MIPS_LO });
                self.set64(block, rd, v);
            }
            17 | 19 => {
                let v = self.reg64(block, rs);
                self.set_field(block, if funct == 17 { MIPS_HI } else { MIPS_LO }, &Type::I64, v);
            }
            // The R5900's multiply also writes `lo` to `rd`.
            24 | 25 if self.r5900 => self.multiply(block, w, funct == 24, false, false),
            24 | 25 | 28 | 29 => {
                let (ty, wide, bits) = if funct < 28 { (Type::I32, Type::I64, 32) } else { (Type::I64, Type::I128, 64) };
                let cast = if funct & 1 == 0 { Cast::SExt } else { Cast::ZExt };
                let a = self.reg(block, rs, &ty);
                let b = self.reg(block, rt, &ty);
                let a = self.m.b.cast(block, cast, ty.clone(), a, wide.clone(), "a");
                let b = self.m.b.cast(block, cast, ty.clone(), b, wide.clone(), "b");
                let p = self.m.b.bin(block, BinOp::Mul, wide.clone(), a, b, "product");
                let lo = self.m.b.cast(block, Cast::Trunc, wide.clone(), p, ty.clone(), "lo");
                let high = self.m.b.bin(block, BinOp::LShr, wide.clone(), p, bits, "high");
                let hi = self.m.b.cast(block, Cast::Trunc, wide, high, ty.clone(), "hi");
                self.set_field(block, MIPS_LO, &ty, lo);
                self.set_field(block, MIPS_HI, &ty, hi);
            }
            26 | 27 | 30 | 31 => {
                let ty = if funct < 30 { Type::I32 } else { Type::I64 };
                return self.divide(block, w, ip, &ty, false);
            }
            32 | 34 | 44 | 46 => {
                let ty = if funct < 44 { Type::I32 } else { Type::I64 };
                let sub = funct & 2 != 0;
                let a = self.reg(block, rs, &ty);
                let b = self.reg(block, rt, &ty);
                let (block, r) = self.checked_sum(block, &ty, a, b, sub, ip);
                self.set(block, rd, &ty, r);
                return block;
            }
            33 | 35 | 45 | 47 => {
                let ty = if funct < 45 { Type::I32 } else { Type::I64 };
                let a = self.reg(block, rs, &ty);
                let b = self.reg(block, rt, &ty);
                let r = self.m.b.bin(block, if funct & 2 != 0 { BinOp::Sub } else { BinOp::Add }, ty.clone(), a, b, "sum");
                self.set(block, rd, &ty, r);
            }
            36..=39 => {
                let a = self.reg64(block, rs);
                let b = self.reg64(block, rt);
                let op = [BinOp::And, BinOp::Or, BinOp::Xor, BinOp::Or][(funct - 36) as usize];
                let mut r = self.m.b.bin(block, op, Type::I64, a, b, "logic");
                if funct == 39 {
                    r = self.m.b.bin(block, BinOp::Xor, Type::I64, r, -1i64, "nor");
                }
                self.set64(block, rd, r);
            }
            42 | 43 => {
                let a = self.reg64(block, rs);
                let b = self.reg64(block, rt);
                let cc = if funct == 42 { ICond::Slt } else { ICond::Ult };
                let c = self.m.b.icmp(block, cc, Type::I64, a, b, "lt");
                let r = self.m.b.cast(block, Cast::ZExt, Type::I1, c, Type::I64, "set");
                self.set64(block, rd, r);
            }
            48..=52 | 54 => {
                let a = self.reg64(block, rs);
                let b = self.reg64(block, rt);
                let cc = [ICond::Sge, ICond::Uge, ICond::Slt, ICond::Ult, ICond::Eq, ICond::Ne, ICond::Ne][(funct - 48) as usize];
                let c = self.m.b.icmp(block, cc, Type::I64, a, b, "trap");
                return self.trap_if(block, c, ip, trap::INT);
            }
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    /// `hi:lo ±= rs * rt`, the words' product at 64 bits, signed or not; each half lands
    /// sign-extended, as a 32-bit result does.
    fn multiply_accumulate(&mut self, block: BlockId, rs: u8, rt: u8, signed: bool, subtract: bool) {
        let cast = if signed { Cast::SExt } else { Cast::ZExt };
        let a = self.reg32(block, rs);
        let b = self.reg32(block, rt);
        let a = self.m.b.cast(block, cast, Type::I32, a, Type::I64, "a");
        let b = self.m.b.cast(block, cast, Type::I32, b, Type::I64, "b");
        let product = self.m.b.bin(block, BinOp::Mul, Type::I64, a, b, "product");
        let hi = self.field(block, MIPS_HI);
        let lo = self.field(block, MIPS_LO);
        let high = self.m.b.bin(block, BinOp::Shl, Type::I64, hi, 32i64, "acc.hi");
        let low = self.m.b.bin(block, BinOp::And, Type::I64, lo, 0xffff_ffff_i64, "acc.lo");
        let acc = self.m.b.bin(block, BinOp::Or, Type::I64, high, low, "acc");
        let acc = self.m.b.bin(block, if subtract { BinOp::Sub } else { BinOp::Add }, Type::I64, acc, product, "acc");
        let lo = self.m.b.cast(block, Cast::Trunc, Type::I64, acc, Type::I32, "lo");
        let high = self.m.b.bin(block, BinOp::LShr, Type::I64, acc, 32i64, "high");
        let hi = self.m.b.cast(block, Cast::Trunc, Type::I64, high, Type::I32, "hi");
        self.set_field(block, MIPS_LO, &Type::I32, lo);
        self.set_field(block, MIPS_HI, &Type::I32, hi);
    }

    /// The Allegrex's `SPECIAL3`: `ext` and `ins` on a range of bits, and the byte and bit
    /// shuffles of `BSHFL` (`wsbh`, `wsbw`, `seb`, `bitrev`, `seh`). A range past the word's
    /// end, and another shuffle, are unpredictable or reserved and trap.
    fn special3(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let (rs, rt, rd, sa) = (w.rs(), w.rt(), w.rd(), u32::from(w.sa()));
        let msb = u32::from(rd);
        match w.funct() {
            0 if sa + msb < 32 => {
                let mask = (1u64 << (msb + 1)) - 1;
                let v = self.reg32(block, rs);
                let shifted = self.m.b.bin(block, BinOp::LShr, Type::I32, v, i64::from(sa), "ext.at");
                let r = self.m.b.bin(block, BinOp::And, Type::I32, shifted, i64::from(mask as u32 as i32), "ext");
                self.set32(block, rt, r);
            }
            4 if msb >= sa => {
                let mask = (((1u64 << (msb - sa + 1)) - 1) << sa) as u32;
                let from = self.reg32(block, rs);
                let old = self.reg32(block, rt);
                let moved = self.m.b.bin(block, BinOp::Shl, Type::I32, from, i64::from(sa), "ins.at");
                let field = self.m.b.bin(block, BinOp::And, Type::I32, moved, i64::from(mask as i32), "ins.field");
                let kept = self.m.b.bin(block, BinOp::And, Type::I32, old, i64::from(!mask as i32), "ins.kept");
                let r = self.m.b.bin(block, BinOp::Or, Type::I32, kept, field, "ins");
                self.set32(block, rt, r);
            }
            0x20 if rs == 0 => {
                let v = self.reg32(block, rt);
                let r = match sa {
                    0x02 => {
                        let up = self.m.b.bin(block, BinOp::Shl, Type::I32, v, 8i64, "wsbh.up");
                        let up = self.m.b.bin(block, BinOp::And, Type::I32, up, i64::from(0xff00_ff00_u32 as i32), "wsbh.hi");
                        let down = self.m.b.bin(block, BinOp::LShr, Type::I32, v, 8i64, "wsbh.down");
                        let down = self.m.b.bin(block, BinOp::And, Type::I32, down, 0x00ff_00ff_i64, "wsbh.lo");
                        self.m.b.bin(block, BinOp::Or, Type::I32, up, down, "wsbh")
                    }
                    0x03 => self.m.intrinsic(block, "llvm.bswap.i32", Type::I32, vec![(Type::I32, v.into())], "wsbw"),
                    0x10 | 0x18 => {
                        let narrow = if sa == 0x10 { Type::I8 } else { Type::I16 };
                        let part = self.m.b.cast(block, Cast::Trunc, Type::I32, v, narrow.clone(), "part");
                        self.m.b.cast(block, Cast::SExt, narrow, part, Type::I32, "sext")
                    }
                    0x14 if self.image.own_words => {
                        self.m.intrinsic(block, "llvm.bitreverse.i32", Type::I32, vec![(Type::I32, v.into())], "bitrev")
                    }
                    // bitrev: the bits of each byte swapped in pairs, nibbles' pairs and nibbles,
                    // then the bytes.
                    0x14 => {
                        let mut v = v;
                        for (shift, mask) in [(1i64, 0x5555_5555_i64), (2, 0x3333_3333), (4, 0x0f0f_0f0f)] {
                            let down = self.m.b.bin(block, BinOp::LShr, Type::I32, v, shift, "bitrev.down");
                            let down = self.m.b.bin(block, BinOp::And, Type::I32, down, mask, "bitrev.lo");
                            let up = self.m.b.bin(block, BinOp::And, Type::I32, v, mask, "bitrev.kept");
                            let up = self.m.b.bin(block, BinOp::Shl, Type::I32, up, shift, "bitrev.up");
                            v = self.m.b.bin(block, BinOp::Or, Type::I32, up, down, "bitrev");
                        }
                        self.m.intrinsic(block, "llvm.bswap.i32", Type::I32, vec![(Type::I32, v.into())], "bitrev")
                    }
                    _ => return self.unsupported(block, w, ip),
                };
                self.set32(block, rd, r);
            }
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    /// The low bits of a register a variable shift takes its amount from.
    fn reg_masked(&mut self, block: BlockId, n: u8, ty: Type, mask: i64) -> ValueId {
        let v = self.reg(block, n, &ty);
        self.m.b.bin(block, BinOp::And, ty, v, mask, "amount")
    }

    /// `rd = c ? rs : rd`.
    fn move_if(&mut self, block: BlockId, c: ValueId, rs: u8, rd: u8) {
        let from = self.reg64(block, rs);
        let old = self.reg64(block, rd);
        let r = self.m.select(block, c, Type::I64, from, old, "moved");
        self.set64(block, rd, r);
    }

    /// `div` and `divu` (`ddiv` and `ddivu` at `ty` I64): the quotient to `lo` and the remainder
    /// to `hi`, or to the R5900's `lo1` and `hi1` with `second`.
    fn divide(&mut self, block: BlockId, w: Word, ip: u64, ty: &Type, second: bool) -> BlockId {
        let signed = w.funct() & 1 == 0;
        let a = self.reg(block, w.rs(), ty);
        let b = self.reg(block, w.rt(), ty);
        if self.r3000 {
            // The R3000 traps on neither and its results are known: by zero the remainder is the
            // dividend and the quotient all ones (one, of a negative dividend divided signed); the
            // most negative number by -1 is itself, with no remainder, as dividing by one gives.
            let zero = self.m.b.icmp(block, ICond::Eq, ty.clone(), b, 0i64, "zero");
            let mut safe = zero;
            if signed {
                let is_min = self.m.b.icmp(block, ICond::Eq, ty.clone(), a, i64::from(i32::MIN), "min");
                let minus = self.m.b.icmp(block, ICond::Eq, ty.clone(), b, -1i64, "minus");
                let both = self.m.b.bin(block, BinOp::And, Type::I1, is_min, minus, "overflow");
                safe = self.m.b.bin(block, BinOp::Or, Type::I1, zero, both, "special");
            }
            let divisor = self.m.select(block, safe, ty.clone(), 1i64, b, "divisor");
            let (div, rem) = if signed { (BinOp::SDiv, BinOp::SRem) } else { (BinOp::UDiv, BinOp::URem) };
            let q = self.m.b.bin(block, div, ty.clone(), a, divisor, "quotient");
            let r = self.m.b.bin(block, rem, ty.clone(), a, divisor, "remainder");
            let by_zero = if signed {
                let negative = self.m.b.icmp(block, ICond::Slt, ty.clone(), a, 0i64, "negative");
                self.m.select(block, negative, ty.clone(), 1i64, -1i64, "quotient.zero")
            } else {
                self.m.value_of(block, ty.clone(), -1i64)
            };
            let q = self.m.select(block, zero, ty.clone(), by_zero, q, "quotient");
            let r = self.m.select(block, zero, ty.clone(), a, r, "remainder");
            self.set_pair(block, second, ty, q, r);
            return block;
        }
        // The quotient of a division by zero, and of the most negative number by -1, is
        // unpredictable: the lift stops rather than pick one. The R5900 traps on neither, and its
        // programs ask about zero themselves; the C of one is a division, and on the console it is
        // the processor's own again.
        let plain = (self.r5900 && self.interpreted.is_none()) || self.image.own_words;
        let mut block = block;
        if !plain {
            let zero = self.m.b.icmp(block, ICond::Eq, ty.clone(), b, 0i64, "zero");
            block = self.trap_if(block, zero, ip, trap::DIVIDE);
        }
        if signed && !plain {
            let min = if *ty == Type::I32 { i64::from(i32::MIN) } else { i64::MIN };
            let is_min = self.m.b.icmp(block, ICond::Eq, ty.clone(), a, min, "min");
            let minus = self.m.b.icmp(block, ICond::Eq, ty.clone(), b, -1i64, "minus");
            let both = self.m.b.bin(block, BinOp::And, Type::I1, is_min, minus, "overflow");
            block = self.trap_if(block, both, ip, trap::DIVIDE_WIDE);
        }
        let (div, rem) = if signed { (BinOp::SDiv, BinOp::SRem) } else { (BinOp::UDiv, BinOp::URem) };
        let q = self.m.b.bin(block, div, ty.clone(), a, b, "quotient");
        let r = self.m.b.bin(block, rem, ty.clone(), a, b, "remainder");
        self.set_pair(block, second, ty, q, r);
        block
    }

    // endregion

    // region The R5900

    /// The upper half of the R5900's general register `n`, or past `$31` of `hi` (`hi1`) and `lo`
    /// (`lo1`); `$0`'s is zero.
    fn upper(&mut self, block: BlockId, n: u8) -> ValueId {
        if n == 0 {
            return self.m.value_of(block, Type::I64, 0i64);
        }
        let p = self.m.upper_ptr(block, u32::from(n));
        let name = format!("{}.u", self.m.gpr_name(u32::from(n)));
        self.m.b.load(block, Type::I64, p, &name)
    }

    fn set_upper(&mut self, block: BlockId, n: u8, value: impl Into<Operand>) {
        if n == 0 {
            return;
        }
        let p = self.m.upper_ptr(block, u32::from(n));
        self.m.b.store(block, Type::I64, value, p);
    }

    /// The 128 bits of register `n`.
    fn reg128(&mut self, block: BlockId, n: u8) -> ValueId {
        if n == 0 {
            return self.m.value_of(block, Type::I128, 0i64);
        }
        let low = self.reg64(block, n);
        let high = self.upper(block, n);
        let low = self.m.b.cast(block, Cast::ZExt, Type::I64, low, Type::I128, "q.lo");
        let high = self.m.b.cast(block, Cast::ZExt, Type::I64, high, Type::I128, "q.hi");
        let high = self.m.b.bin(block, BinOp::Shl, Type::I128, high, 64i64, "q.high");
        self.m.b.bin(block, BinOp::Or, Type::I128, high, low, "q")
    }

    /// Writes the 128 bits of register `n`; a write to `$0` is dropped.
    fn set128(&mut self, block: BlockId, n: u8, value: ValueId) {
        if n == 0 {
            return;
        }
        let low = self.m.b.cast(block, Cast::Trunc, Type::I128, value, Type::I64, "q.lo");
        let high = self.m.b.bin(block, BinOp::LShr, Type::I128, value, 64i64, "q.high");
        let high = self.m.b.cast(block, Cast::Trunc, Type::I128, high, Type::I64, "q.hi");
        self.set64(block, n, low);
        self.set_upper(block, n, high);
    }

    /// Register `n` as the vector `ty` of its 128 bits.
    fn vec(&mut self, block: BlockId, n: u8, ty: &Type) -> ValueId {
        let q = self.reg128(block, n);
        self.m.b.cast(block, Cast::Bitcast, Type::I128, q, ty.clone(), "v")
    }

    fn set_vec(&mut self, block: BlockId, n: u8, ty: &Type, value: ValueId) {
        if n == 0 {
            return;
        }
        let q = self.m.b.cast(block, Cast::Bitcast, ty.clone(), value, Type::I128, "q");
        self.set128(block, n, q);
    }

    /// Writes the `lo` and `hi` of a multiply or a divide: the first pair, or the R5900's second
    /// (`lo1`, `hi1`) with `second`; a 32-bit half is sign-extended into its register.
    fn set_pair(&mut self, block: BlockId, second: bool, ty: &Type, lo: ValueId, hi: ValueId) {
        if !second {
            self.set_field(block, MIPS_LO, ty, lo);
            self.set_field(block, MIPS_HI, ty, hi);
            return;
        }
        let lo = self.m.b.cast(block, Cast::SExt, Type::I32, lo, Type::I64, "lo1.x");
        let hi = self.m.b.cast(block, Cast::SExt, Type::I32, hi, Type::I64, "hi1.x");
        self.set_upper(block, MIPS_LO, lo);
        self.set_upper(block, MIPS_HI, hi);
    }

    /// The low word of `lo` or `hi` (`n`), of the first pair or the second.
    fn pair_word(&mut self, block: BlockId, second: bool, n: u8) -> ValueId {
        let whole = if second { self.upper(block, n) } else { self.reg64(block, n) };
        self.m.b.cast(block, Cast::Trunc, Type::I64, whole, Type::I32, "w")
    }

    /// The R5900's 32-bit multiplies: `rs * rt`, signed or not, into `lo` and `hi`, or the second
    /// pair with `second`; `accumulate` adds the product to the 64 bits the pair held (`madd`).
    /// Each half is sign-extended into its register, and `rd` takes the new `lo`.
    fn multiply(&mut self, block: BlockId, w: Word, signed: bool, accumulate: bool, second: bool) {
        let cast = if signed { Cast::SExt } else { Cast::ZExt };
        let a = self.reg32(block, w.rs());
        let b = self.reg32(block, w.rt());
        let a = self.m.b.cast(block, cast, Type::I32, a, Type::I64, "a");
        let b = self.m.b.cast(block, cast, Type::I32, b, Type::I64, "b");
        let mut p = self.m.b.bin(block, BinOp::Mul, Type::I64, a, b, "product");
        if accumulate {
            let lo = self.pair_word(block, second, MIPS_LO);
            let hi = self.pair_word(block, second, MIPS_HI);
            let lo = self.m.b.cast(block, Cast::ZExt, Type::I32, lo, Type::I64, "acc.lo");
            let hi = self.m.b.cast(block, Cast::ZExt, Type::I32, hi, Type::I64, "acc.hi");
            let high = self.m.b.bin(block, BinOp::Shl, Type::I64, hi, 32i64, "acc.high");
            let acc = self.m.b.bin(block, BinOp::Or, Type::I64, high, lo, "acc");
            p = self.m.b.bin(block, BinOp::Add, Type::I64, p, acc, "sum");
        }
        let lo = self.m.b.cast(block, Cast::Trunc, Type::I64, p, Type::I32, "lo");
        let high = self.m.b.bin(block, BinOp::LShr, Type::I64, p, 32i64, "high");
        let hi = self.m.b.cast(block, Cast::Trunc, Type::I64, high, Type::I32, "hi");
        self.set_pair(block, second, &Type::I32, lo, hi);
        self.set32(block, w.rd(), lo);
    }

    /// The `MMI` opcode: the multiplies of the second pipeline and the moves of `hi1` and `lo1`,
    /// the parallel shifts, and the four groups of the multimedia instructions on the 128-bit
    /// registers as vectors of words, halfwords or bytes. An operation the lift does not cover
    /// (the parallel multiplies and divides, `pmfhl`, `pmthl`, `qfsrv`, `plzcw`, `pext5`,
    /// `ppac5`, `padsbh`) traps with its address.
    fn mmi(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let funct = w.funct();
        match funct {
            0x00 | 0x01 | 0x20 | 0x21 => self.multiply(block, w, funct & 1 == 0, true, funct >= 0x20),
            0x18 | 0x19 => self.multiply(block, w, funct == 0x18, false, true),
            0x1a | 0x1b => return self.divide(block, w, ip, &Type::I32, true),
            0x10 | 0x12 => {
                let v = self.upper(block, if funct == 0x10 { MIPS_HI } else { MIPS_LO });
                self.set64(block, w.rd(), v);
            }
            0x11 | 0x13 => {
                let v = self.reg64(block, w.rs());
                self.set_upper(block, if funct == 0x11 { MIPS_HI } else { MIPS_LO }, v);
            }
            // psllh, psrlh, psrah, psllw, psrlw, psraw: each lane by the shift amount, of which a
            // halfword takes the low four bits.
            0x34 | 0x36 | 0x37 | 0x3c | 0x3e | 0x3f => {
                let (ty, amount) = if funct < 0x3c {
                    (Type::vector(8, Type::I16), i64::from(w.sa() & 15))
                } else {
                    (Type::vector(4, Type::I32), i64::from(w.sa()))
                };
                let op = [BinOp::Shl, BinOp::Shl, BinOp::LShr, BinOp::AShr][(funct & 3) as usize];
                let v = self.vec(block, w.rt(), &ty);
                let r = self.m.b.bin(block, op, ty.clone(), v, amount, "pshift");
                self.set_vec(block, w.rd(), &ty, r);
            }
            0x08 => return self.mmi_lanes(block, w, ip, false),
            0x28 => return self.mmi_lanes(block, w, ip, true),
            0x09 => return self.mmi_whole(block, w, ip, false),
            0x29 => return self.mmi_whole(block, w, ip, true),
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    /// MMI0 and MMI1 (`one`), whose operation number in the shift-amount field says the lanes
    /// (bits 2 and 3: words, halfwords, bytes) and the operation: the sums, wrapping or saturated
    /// (signed in MMI0, unsigned in MMI1), the compares, the maxima and minima, the absolute
    /// values (saturated, as the EE's are), the extensions that interleave the low (MMI0) or the
    /// high (MMI1) halves of `rt` and `rs`, and the packs of their even lanes.
    fn mmi_lanes(&mut self, block: BlockId, w: Word, ip: u64, one: bool) -> BlockId {
        let sa = w.sa();
        let (count, bits) = match (sa >> 2) & 3 {
            0 => (4, 32),
            1 => (8, 16),
            2 => (16, 8),
            _ => return self.unsupported(block, w, ip),
        };
        let ty = Type::vector(count, Type::Int(bits));
        let a = self.vec(block, w.rs(), &ty);
        let b = self.vec(block, w.rt(), &ty);
        let half = count / 2;
        let r = match (one, sa >= 16, sa & 3) {
            (false, false, 0) => self.m.b.bin(block, BinOp::Add, ty.clone(), a, b, "padd"),
            (false, false, 1) => self.m.b.bin(block, BinOp::Sub, ty.clone(), a, b, "psub"),
            (false, false, 2) => self.lane_compare(block, ICond::Sgt, &ty, a, b),
            (false, false, 3) if bits != 8 => self.lane_pick(block, ICond::Sgt, &ty, a, b),
            (true, false, 1) if bits != 8 => self.lane_abs(block, &ty, b),
            (true, false, 2) => self.lane_compare(block, ICond::Eq, &ty, a, b),
            (true, false, 3) if bits != 8 => self.lane_pick(block, ICond::Slt, &ty, a, b),
            (_, true, 0 | 1) => self.lane_saturate(block, &ty, a, b, !one, sa & 1 == 1),
            (_, true, 2) => {
                let base = if one { half } else { 0 };
                let mask: Vec<i32> = (0..half).flat_map(|k| [(base + k) as i32, (count + base + k) as i32]).collect();
                self.shuffle(block, &ty, b, a, mask)
            }
            (false, true, 3) => {
                let mask: Vec<i32> = (0..count).map(|k| (2 * k) as i32).collect();
                self.shuffle(block, &ty, b, a, mask)
            }
            _ => return self.unsupported(block, w, ip),
        };
        self.set_vec(block, w.rd(), &ty, r);
        block
    }

    /// MMI2 and MMI3 (`three`): the moves of the 128-bit `hi` and `lo`, the logic on the whole
    /// register, the variable shifts of the even words, and the copies, interleaves and
    /// exchanges of lanes.
    fn mmi_whole(&mut self, block: BlockId, w: Word, ip: u64, three: bool) -> BlockId {
        let (rs, rt, rd) = (w.rs(), w.rt(), w.rd());
        let (w32, w16) = (Type::vector(4, Type::I32), Type::vector(8, Type::I16));
        match (three, w.sa()) {
            (false, 2) => self.shift_words(block, w, BinOp::Shl),
            (false, 3) => self.shift_words(block, w, BinOp::LShr),
            (true, 3) => self.shift_words(block, w, BinOp::AShr),
            (false, 8 | 9) => {
                let v = self.reg128(block, if w.sa() == 8 { MIPS_HI } else { MIPS_LO });
                self.set128(block, rd, v);
            }
            (true, 8 | 9) => {
                let v = self.reg128(block, rs);
                self.set128(block, if w.sa() == 8 { MIPS_HI } else { MIPS_LO }, v);
            }
            (_, 18 | 19) => {
                let op = match (three, w.sa()) {
                    (false, 18) => BinOp::And,
                    (false, _) => BinOp::Xor,
                    _ => BinOp::Or,
                };
                // On each half by itself: a register copied, or cleared, is no vector.
                let halves = [(self.reg64(block, rs), self.reg64(block, rt)), (self.upper(block, rs), self.upper(block, rt))];
                let [low, high] = halves.map(|(a, b)| {
                    let r = self.m.b.bin(block, op, Type::I64, a, b, "plogic");
                    if three && w.sa() == 19 { self.m.b.bin(block, BinOp::Xor, Type::I64, r, -1i64, "pnor") } else { r }
                });
                self.set64(block, rd, low);
                self.set_upper(block, rd, high);
            }
            // pcpyld: rt's low doubleword, then rs's; pcpyud: rs's high doubleword, then rt's.
            (_, 14) => {
                let (low, high) =
                    if three { (self.upper(block, rs), self.upper(block, rt)) } else { (self.reg64(block, rt), self.reg64(block, rs)) };
                self.set64(block, rd, low);
                self.set_upper(block, rd, high);
            }
            // pinth: rt's low halfwords between rs's high ones; pinteh: the even halfwords of each.
            (false, 10) => self.permute(block, rd, &w16, rt, rs, &[0, 12, 1, 13, 2, 14, 3, 15]),
            (true, 10) => self.permute(block, rd, &w16, rt, rs, &[0, 8, 2, 10, 4, 12, 6, 14]),
            // pexeh, prevh, pexch, pcpyh: the halfwords of rt in each doubleword; pexew, prot3w,
            // pexcw: its words.
            (false, 26) => self.permute(block, rd, &w16, rt, rt, &[2, 1, 0, 3, 6, 5, 4, 7]),
            (false, 27) => self.permute(block, rd, &w16, rt, rt, &[3, 2, 1, 0, 7, 6, 5, 4]),
            (true, 26) => self.permute(block, rd, &w16, rt, rt, &[0, 2, 1, 3, 4, 6, 5, 7]),
            (true, 27) => self.permute(block, rd, &w16, rt, rt, &[0, 0, 0, 0, 4, 4, 4, 4]),
            (false, 30) => self.permute(block, rd, &w32, rt, rt, &[2, 1, 0, 3]),
            (false, 31) => self.permute(block, rd, &w32, rt, rt, &[1, 2, 0, 3]),
            (true, 30) => self.permute(block, rd, &w32, rt, rt, &[0, 2, 1, 3]),
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    /// The lanes `mask` picks of `a` and `b` taken together.
    fn shuffle(&mut self, block: BlockId, ty: &Type, a: ValueId, b: ValueId, mask: Vec<i32>) -> ValueId {
        self.m.b.value(block, Inst::ShuffleVector { ty: ty.clone(), a: a.into(), b: b.into(), mask }, "pshuf")
    }

    /// `rd` = the lanes `mask` picks of registers `first` and `second` as vectors `ty`.
    fn permute(&mut self, block: BlockId, rd: u8, ty: &Type, first: u8, second: u8, mask: &[i32]) {
        let a = self.vec(block, first, ty);
        let b = self.vec(block, second, ty);
        let r = self.shuffle(block, ty, a, b, mask.to_vec());
        self.set_vec(block, rd, ty, r);
    }

    /// All ones in each lane where `a cond b` holds.
    fn lane_compare(&mut self, block: BlockId, cond: ICond, ty: &Type, a: ValueId, b: ValueId) -> ValueId {
        let Type::Vector(n, _) = ty else { unreachable!("a lane compare on {ty}") };
        let c = self.m.b.icmp(block, cond, ty.clone(), a, b, "pc");
        self.m.b.cast(block, Cast::SExt, Type::vector(*n, Type::I1), c, ty.clone(), "pc.m")
    }

    /// `a` in each lane where `a cond b` holds, `b` elsewhere: the maxima and minima.
    fn lane_pick(&mut self, block: BlockId, cond: ICond, ty: &Type, a: ValueId, b: ValueId) -> ValueId {
        let c = self.m.b.icmp(block, cond, ty.clone(), a, b, "pc");
        self.m.select(block, c, ty.clone(), a, b, "ppick")
    }

    /// The absolute value of each lane, the most negative number's the most positive.
    fn lane_abs(&mut self, block: BlockId, ty: &Type, v: ValueId) -> ValueId {
        let bits = ty.bits().unwrap_or(0) / ty_lanes(ty);
        let (min, max) = (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1);
        let not = self.m.b.bin(block, BinOp::Xor, ty.clone(), v, -1i64, "pnot");
        let neg = self.m.b.bin(block, BinOp::Add, ty.clone(), not, 1i64, "pneg");
        let below = self.m.b.icmp(block, ICond::Slt, ty.clone(), v, 0i64, "pneg.c");
        let r = self.m.select(block, below, ty.clone(), neg, v, "pabs");
        let at_min = self.m.b.icmp(block, ICond::Eq, ty.clone(), v, min, "pmin.c");
        self.m.select(block, at_min, ty.clone(), max, r, "pabs.s")
    }

    /// Each lane's `a + b`, or `a - b` with `sub`, saturated to the lane's range, signed or not:
    /// the sum at twice the width, clamped.
    fn lane_saturate(&mut self, block: BlockId, ty: &Type, a: ValueId, b: ValueId, signed: bool, sub: bool) -> ValueId {
        let n = ty_lanes(ty);
        let bits = ty.bits().unwrap_or(0) / n;
        let wide = Type::vector(n, Type::Int((bits * 2) as u16));
        let cast = if signed { Cast::SExt } else { Cast::ZExt };
        let a = self.m.b.cast(block, cast, ty.clone(), a, wide.clone(), "sat.a");
        let b = self.m.b.cast(block, cast, ty.clone(), b, wide.clone(), "sat.b");
        let r = self.m.b.bin(block, if sub { BinOp::Sub } else { BinOp::Add }, wide.clone(), a, b, "sat");
        let (min, max) = if signed { (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1) } else { (0, (1i64 << bits) - 1) };
        let over = self.m.b.icmp(block, ICond::Sgt, wide.clone(), r, max, "sat.over");
        let r = self.m.select(block, over, wide.clone(), max, r, "sat.max");
        let under = self.m.b.icmp(block, ICond::Slt, wide.clone(), r, min, "sat.under");
        let r = self.m.select(block, under, wide.clone(), min, r, "sat.min");
        self.m.b.cast(block, Cast::Trunc, wide, r, ty.clone(), "sat.r")
    }

    /// `psllvw`, `psrlvw`, `psravw`: each even word of `rt` shifted by the low five bits of the
    /// same word of `rs`, its 32-bit result sign-extended into the doubleword.
    fn shift_words(&mut self, block: BlockId, w: Word, op: BinOp) {
        let (w32, pair) = (Type::vector(4, Type::I32), Type::vector(2, Type::I32));
        let v = self.vec(block, w.rt(), &w32);
        let s = self.vec(block, w.rs(), &w32);
        let v = self.shuffle(block, &w32, v, v, vec![0, 2]);
        let s = self.shuffle(block, &w32, s, s, vec![0, 2]);
        let s = self.m.b.bin(block, BinOp::And, pair.clone(), s, 31i64, "pamount");
        let r = self.m.b.bin(block, op, pair.clone(), v, s, "pshift");
        let w64 = Type::vector(2, Type::I64);
        let r = self.m.b.cast(block, Cast::SExt, pair, r, w64.clone(), "pshift.x");
        self.set_vec(block, w.rd(), &w64, r);
    }

    // endregion

    // region The GTE

    /// Coprocessor 2 of the R3000, the GTE: a command (bit 25 set) is a call on its runtime
    /// function with the GTE's registers and the command word; `mfc2`, `cfc2`, `mtc2`, `ctc2`,
    /// `lwc2` and `swc2` move a register.
    fn cop2(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let block = self.usable(block, 2, ip);
        let (rt, rd) = (w.rt(), w.rd());
        match (w.op(), w.rs()) {
            (18, 16..=31) => {
                let Some(name) = crate::state::gte_command(w.funct()) else {
                    return self.unsupported(block, w, ip);
                };
                let args = vec![(Type::Ptr, crate::state::gte_slot(0)), (Type::I64, i64::from(w.0).into())];
                self.m.b.call(block, crate::state::gte_type(), Callee::Direct(name), args, "");
            }
            (18, 0) => {
                let v = self.gte_data(block, rd);
                self.set32(block, rt, v);
            }
            (18, 2) => {
                let v = self.gte_slot(block, 32 + rd);
                self.set32(block, rt, v);
            }
            (18, 4) => {
                let v = self.reg32(block, rt);
                self.set_gte_data(block, rd, v);
            }
            (18, 6) => {
                let v = self.reg32(block, rt);
                self.set_gte_control(block, rd, v);
            }
            (50, _) => {
                let addr = self.address(block, w);
                let block = self.aligned(block, w, addr, &Type::I32, false, ip);
                let v = self.guest_load(block, Type::I32, addr, "ld");
                self.set_gte_data(block, rt, v);
                return block;
            }
            (58, _) => {
                let addr = self.address(block, w);
                let block = self.aligned(block, w, addr, &Type::I32, true, ip);
                let v = self.gte_data(block, rt);
                self.guest_store(block, Type::I32, v, addr);
                return block;
            }
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    fn gte_slot(&mut self, block: BlockId, slot: u8) -> ValueId {
        self.m.b.load(block, Type::I32, crate::state::gte_slot(u32::from(slot)), &format!("gte{slot}"))
    }

    fn set_gte_slot(&mut self, block: BlockId, slot: u8, value: impl Into<Operand>) {
        self.m.b.store(block, Type::I32, value, crate::state::gte_slot(u32::from(slot)));
    }

    /// Data register `n` as `mfc2` reads it. The global holds each register as it reads, but for
    /// those the GTE computes on the read: `SXYP` mirrors `SXY2`, `IRGB` and `ORGB` pack `IR1..3`
    /// saturated to five bits, `LZCR` counts the leading bits of `LZCS` that equal its sign.
    fn gte_data(&mut self, block: BlockId, n: u8) -> ValueId {
        match n {
            15 => self.gte_slot(block, 14),
            28 | 29 => {
                let mut packed = self.m.value_of(block, Type::I32, 0i64);
                for k in 0..3u8 {
                    let ir = self.gte_slot(block, 9 + k);
                    let s = self.m.b.bin(block, BinOp::AShr, Type::I32, ir, 7i64, "ir.s");
                    let low = self.m.b.icmp(block, ICond::Slt, Type::I32, s, 0i64, "ir.low");
                    let high = self.m.b.icmp(block, ICond::Sgt, Type::I32, s, 0x1fi64, "ir.high");
                    let c = self.m.select(block, high, Type::I32, 0x1fi64, s, "ir.top");
                    let c = self.m.select(block, low, Type::I32, 0i64, c, "ir.c");
                    let at = self.m.b.bin(block, BinOp::Shl, Type::I32, c, i64::from(5 * k), "ir.at");
                    packed = self.m.b.bin(block, BinOp::Or, Type::I32, packed, at, "orgb");
                }
                packed
            }
            31 => {
                let v = self.gte_slot(block, 30);
                let sign = self.m.b.bin(block, BinOp::AShr, Type::I32, v, 31i64, "lzcs.sign");
                let x = self.m.b.bin(block, BinOp::Xor, Type::I32, v, sign, "lzcs.x");
                let args = vec![(Type::I32, x.into()), (Type::I1, 0i64.into())];
                self.m.intrinsic(block, "llvm.ctlz.i32", Type::I32, args, "lzcr")
            }
            _ => self.gte_slot(block, n),
        }
    }

    /// Writes data register `n` as `mtc2` does: a 16-bit register keeps its half, sign- or
    /// zero-extended as it reads; `SXYP` pushes the screen-coordinate FIFO; `IRGB` sets `IR1..3`
    /// from its three five-bit fields; `ORGB` and `LZCR` are read-only.
    fn set_gte_data(&mut self, block: BlockId, n: u8, value: ValueId) {
        match n {
            1 | 3 | 5 | 8..=11 => {
                let half = self.m.b.cast(block, Cast::Trunc, Type::I32, value, Type::I16, "gte.h");
                let v = self.m.b.cast(block, Cast::SExt, Type::I16, half, Type::I32, "gte.x");
                self.set_gte_slot(block, n, v);
            }
            7 | 16..=19 => {
                let v = self.m.b.bin(block, BinOp::And, Type::I32, value, 0xffffi64, "gte.u");
                self.set_gte_slot(block, n, v);
            }
            15 => {
                let s1 = self.gte_slot(block, 13);
                let s2 = self.gte_slot(block, 14);
                self.set_gte_slot(block, 12, s1);
                self.set_gte_slot(block, 13, s2);
                self.set_gte_slot(block, 14, value);
            }
            28 => {
                for k in 0..3u8 {
                    let field = self.m.b.bin(block, BinOp::LShr, Type::I32, value, i64::from(5 * k), "irgb.f");
                    let field = self.m.b.bin(block, BinOp::And, Type::I32, field, 0x1fi64, "irgb.f");
                    let ir = self.m.b.bin(block, BinOp::Shl, Type::I32, field, 7i64, "irgb.ir");
                    self.set_gte_slot(block, 9 + k, ir);
                }
                self.set_gte_slot(block, 28, value);
            }
            29 | 31 => {}
            _ => self.set_gte_slot(block, n, value),
        }
    }

    /// Writes control register `n` as `ctc2` does: the 16-bit ones sign-extended as they read
    /// (`H` too, as the hardware reads it); `FLAG` keeps bits 12 to 30, with bit 31 the OR of its
    /// error bits.
    fn set_gte_control(&mut self, block: BlockId, n: u8, value: ValueId) {
        let v = match n {
            4 | 12 | 20 | 26 | 27 | 29 | 30 => {
                let half = self.m.b.cast(block, Cast::Trunc, Type::I32, value, Type::I16, "gte.h");
                self.m.b.cast(block, Cast::SExt, Type::I16, half, Type::I32, "gte.x")
            }
            31 => {
                let kept = self.m.b.bin(block, BinOp::And, Type::I32, value, 0x7fff_f000i64, "flag");
                let errors = self.m.b.bin(block, BinOp::And, Type::I32, value, 0x7f87_e000i64, "flag.err");
                let any = self.m.b.icmp(block, ICond::Ne, Type::I32, errors, 0i64, "flag.any");
                let top = self.m.select(block, any, Type::I32, i64::from(i32::MIN), 0i64, "flag.top");
                self.m.b.bin(block, BinOp::Or, Type::I32, kept, top, "flag")
            }
            _ => value,
        };
        self.set_gte_slot(block, 32 + n, v);
    }

    // endregion

    // region The FPU

    fn cop1(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let (fmt, rt, fs) = (w.rs(), w.rt(), w.rd());
        match fmt {
            0 | 1 => {
                let v = self.fpr(block, fs, fmt == 1);
                if fmt == 0 { self.set32(block, rt, v) } else { self.set64(block, rt, v) }
            }
            4 => {
                let v = self.reg32(block, rt);
                self.set_fpr(block, fs, false, v);
            }
            5 => {
                let v = self.reg64(block, rt);
                self.set_fpr(block, fs, true, v);
            }
            // cfc1 of the FCSR: the field, with the condition codes in their bits.
            2 if fs == 31 => {
                let p = self.m.field_ptr(block, MIPS_FCSR, "p.fcsr");
                let v = self.m.b.load(block, Type::I32, p, "fcsr");
                let mut v = self.m.b.bin(block, BinOp::And, Type::I32, v, !FCC_BITS, "fcsr.rest");
                for cc in 0..8 {
                    let f = self.fcc(block, cc);
                    let f = self.m.b.cast(block, Cast::ZExt, Type::I1, f, Type::I32, "fcc.w");
                    let at = self.m.b.bin(block, BinOp::Shl, Type::I32, f, fcc_bit(cc), "fcc.at");
                    v = self.m.b.bin(block, BinOp::Or, Type::I32, v, at, "fcsr");
                }
                self.set32(block, rt, v);
            }
            6 if fs == 31 => {
                let v = self.reg32(block, rt);
                let p = self.m.field_ptr(block, MIPS_FCSR, "p.fcsr");
                self.m.b.store(block, Type::I32, v, p);
                for cc in 0..8 {
                    let at = self.m.b.bin(block, BinOp::LShr, Type::I32, v, fcc_bit(cc), "fcc.at");
                    let f = self.m.b.cast(block, Cast::Trunc, Type::I32, at, Type::I1, "fcc");
                    self.set_fcc(block, cc, f);
                }
            }
            16 | 17 => return self.fpu_arith(block, w, ip, fmt == 17),
            // cvt.s and cvt.d of a word (W) or a long (L).
            20 | 21 if matches!(w.funct(), 32 | 33) => {
                let long = fmt == 21;
                let bits = self.fpr(block, fs, long);
                let double = w.funct() == 33;
                let to = float_types(double).1;
                let v = self.m.b.cast(block, Cast::SIToFP, float_types(long).0, bits, to, "cvt");
                self.set_freg(block, w.sa(), double, v);
            }
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    /// The `S` and `D` formats: `fd = fs op ft`, the conversions, the moves and the compares.
    fn fpu_arith(&mut self, block: BlockId, w: Word, ip: u64, double: bool) -> BlockId {
        let (ft, fs, fd) = (w.rt(), w.rd(), w.sa());
        let (ity, fty) = float_types(double);
        let sign = if double { i64::MIN } else { i64::from(i32::MIN) };
        let suffix = if double { "f64" } else { "f32" };
        let funct = w.funct();
        match funct {
            0..=3 => {
                let op = [BinOp::FAdd, BinOp::FSub, BinOp::FMul, BinOp::FDiv][funct as usize];
                let a = self.freg(block, fs, double);
                let b = self.freg(block, ft, double);
                let r = self.m.b.bin(block, op, fty, a, b, "f");
                self.set_freg(block, fd, double, r);
            }
            4 => {
                let a = self.freg(block, fs, double);
                let r = self.m.intrinsic(block, &format!("llvm.sqrt.{suffix}"), fty.clone(), vec![(fty, a.into())], "sqrt");
                self.set_freg(block, fd, double, r);
            }
            // abs, mov, neg: on the bits, which keeps a NaN's payload as the FPU does.
            5..=7 => {
                let a = self.fpr(block, fs, double);
                let r = match funct {
                    5 => self.m.b.bin(block, BinOp::And, ity, a, !sign, "abs"),
                    6 => a,
                    _ => self.m.b.bin(block, BinOp::Xor, ity, a, sign, "neg"),
                };
                self.set_fpr(block, fd, double, r);
            }
            12..=15 | 36 if self.allegrex && self.image.own_words && !double => {
                let a = self.freg(block, fs, false);
                let ty = crate::state::allegrex_word_type("float").expect("a word's function");
                let args = vec![(Type::I32, Operand::Int(i128::from(w.0))), (Type::Float, a.into())];
                let name = format!("{}float", crate::state::ALLEGREX_WORD);
                let r = self.m.b.call(block, ty, Callee::Direct(name), args, "word").expect("it has a result");
                self.set_fpr(block, fd, false, r);
            }
            // round, trunc, ceil, floor to a long (8..=11) or a word; cvt.w and cvt.l round to nearest.
            8..=15 | 36 | 37 => {
                let a = self.freg(block, fs, double);
                let (mode, long) = if funct >= 36 { (0, funct == 37) } else { (funct & 3, funct < 12) };
                let r = self.float_to_int(block, a, double, mode, long);
                self.set_fpr(block, fd, long, r);
            }
            32 if double => {
                let a = self.freg(block, fs, true);
                let r = self.m.b.cast(block, Cast::FPTrunc, Type::Double, a, Type::Float, "cvt");
                self.set_freg(block, fd, false, r);
            }
            33 if !double => {
                let a = self.freg(block, fs, false);
                let r = self.m.b.cast(block, Cast::FPExt, Type::Float, a, Type::Double, "cvt");
                self.set_freg(block, fd, true, r);
            }
            17..=19 => {
                let c = if funct == 17 {
                    let f = self.fcc(block, w.branch_cc());
                    if w.tests_true() { f } else { self.m.b.bin(block, BinOp::Xor, Type::I1, f, 1i64, "not") }
                } else {
                    let t = self.reg64(block, ft);
                    let cc = if funct == 18 { ICond::Eq } else { ICond::Ne };
                    self.m.b.icmp(block, cc, Type::I64, t, 0i64, "c")
                };
                let from = self.fpr(block, fs, double);
                let old = self.fpr(block, fd, double);
                let r = self.m.select(block, c, ity, from, old, "moved");
                self.set_fpr(block, fd, double, r);
            }
            // c.cond.fmt: bit 0 of the condition takes unordered, bit 1 equal, bit 2 less; bit 3,
            // the signalling form, changes no result.
            48..=63 => {
                let a = self.freg(block, fs, double);
                let b = self.freg(block, ft, double);
                let mut r = self.m.value_of(block, Type::I1, 0i64);
                for (bit, cond) in [(1, FCond::Uno), (2, FCond::Oeq), (4, FCond::Olt)] {
                    if funct & bit != 0 {
                        let c = self.m.b.value(block, Inst::FCmp { cond, ty: fty.clone(), lhs: a.into(), rhs: b.into() }, cond.name());
                        r = self.m.b.bin(block, BinOp::Or, Type::I1, r, c, "fcc");
                    }
                }
                self.set_fcc(block, i64::from((w.0 >> 8) & 7), r);
            }
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    /// A float rounded by `mode` (to nearest, toward zero, up, down) to a word or a long; a value
    /// out of range or a NaN gives the FPU's invalid result, the largest positive integer.
    fn float_to_int(&mut self, block: BlockId, a: ValueId, double: bool, mode: u32, long: bool) -> ValueId {
        let fty = float_types(double).1;
        let suffix = if double { "f64" } else { "f32" };
        let rounding = ["roundeven", "trunc", "ceil", "floor"][mode as usize];
        let r = self.m.intrinsic(block, &format!("llvm.{rounding}.{suffix}"), fty.clone(), vec![(fty.clone(), a.into())], "rounded");
        let (ity, bits) = if long { (Type::I64, 64) } else { (Type::I32, 32) };
        let limit = 2f64.powi(bits - 1);
        let low = self.m.b.value(block, Inst::FCmp { cond: FCond::Oge, ty: fty.clone(), lhs: r.into(), rhs: Operand::Float(-limit) }, "ge");
        let high = self.m.b.value(block, Inst::FCmp { cond: FCond::Olt, ty: fty.clone(), lhs: r.into(), rhs: Operand::Float(limit) }, "lt");
        let fits = self.m.b.bin(block, BinOp::And, Type::I1, low, high, "fits");
        let v = self.m.intrinsic(block, &format!("llvm.fptosi.sat.i{bits}.{suffix}"), ity.clone(), vec![(fty, r.into())], "int");
        let invalid = if long { i64::MAX } else { i64::from(i32::MAX) };
        self.m.select(block, fits, ity, v, invalid, "cvt")
    }

    /// The R5900's FPU: the moves to and from the general registers and the control register as
    /// MIPS's; the `S` format's arithmetic, its conversions and its multiply-adds as calls on
    /// `ra_f32_ftz_*`, the compares too; `mov`, `abs` and `neg` on the bits; `max` and `min` on the
    /// order of the values; and `cvt.s.w` of the `W` format.
    fn ee_cop1(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let (fmt, ft, fs, fd, funct) = (w.rs(), w.rt(), w.rd(), w.sa(), w.funct());
        match (fmt, funct) {
            (0 | 2 | 4 | 6, _) => return self.cop1(block, w, ip),
            (16, 5..=7) => return self.fpu_arith(block, w, ip, false),
            (16, 0..=3) => {
                let r = self.ee_on(block, ["add", "sub", "mul", "div"][funct as usize], &[fs, ft]);
                self.set_fpr(block, fd, false, r);
            }
            // sqrt.s fd, ft and rsqrt.s fd, fs, ft: `fs / sqrt(ft)`.
            (16, 4) => {
                let r = self.ee_on(block, "sqrt", &[ft]);
                self.set_fpr(block, fd, false, r);
            }
            (16, 0x16) => {
                let r = self.ee_on(block, "rsqrt", &[fs, ft]);
                self.set_fpr(block, fd, false, r);
            }
            (16, 0x24) => {
                let r = self.ee_on(block, "cvt_w_s", &[fs]);
                self.set_fpr(block, fd, false, r);
            }
            (20, 0x20) => {
                let r = self.ee_on(block, "cvt_s_w", &[fs]);
                self.set_fpr(block, fd, false, r);
            }
            // adda, suba, mula: the accumulator takes `fs op ft`.
            (16, 0x18..=0x1a) => {
                let r = self.ee_on(block, ["add", "sub", "mul"][(funct - 0x18) as usize], &[fs, ft]);
                self.set_acc(block, r);
            }
            // madd, msub into `fd`, madda, msuba into the accumulator: the accumulator plus or
            // minus the product, which is rounded as `mul.s` rounds it.
            (16, 0x1c..=0x1f) => {
                let product = self.ee_on(block, "mul", &[fs, ft]);
                let acc = self.acc(block);
                let r = self.ee_fpu(block, if funct & 1 == 0 { "add" } else { "sub" }, vec![acc, product]);
                if funct < 0x1e {
                    self.set_fpr(block, fd, false, r);
                } else {
                    self.set_acc(block, r);
                }
            }
            // max, min: the operand itself, `fs` on a tie.
            (16, 0x28 | 0x29) => {
                let (a, b) = (self.fpr(block, fs, false), self.fpr(block, ft, false));
                let (x, y) = (self.ee_order(block, a), self.ee_order(block, b));
                let c = if funct == 0x28 {
                    self.m.b.icmp(block, ICond::Slt, Type::I32, x, y, "lt")
                } else {
                    self.m.b.icmp(block, ICond::Slt, Type::I32, y, x, "gt")
                };
                let r = self.m.select(block, c, Type::I32, b, a, if funct == 0x28 { "max" } else { "min" });
                self.set_fpr(block, fd, false, r);
            }
            // c.f, c.eq, c.lt, c.le: the one condition flag, no NaN to be unordered.
            (16, 0x30 | 0x32 | 0x34 | 0x36) => {
                let c = if funct == 0x30 {
                    self.m.value_of(block, Type::I1, 0i64)
                } else {
                    let which = ((funct - 0x32) / 2) as usize;
                    if self.interpreted.is_some() {
                        // Compiled as it runs, a call takes longer than the compare.
                        let (a, b) = (self.fpr(block, fs, false), self.fpr(block, ft, false));
                        let (x, y) = (self.ee_order(block, a), self.ee_order(block, b));
                        self.m.b.icmp(block, [ICond::Eq, ICond::Slt, ICond::Sle][which], Type::I32, x, y, "fcc")
                    } else {
                        let holds = self.ee_on(block, ["eq", "lt", "le"][which], &[fs, ft]);
                        self.m.b.icmp(block, ICond::Ne, Type::I32, holds, 0i64, "fcc")
                    }
                };
                self.set_fcc(block, 0, c);
            }
            _ => return self.unsupported(block, w, ip),
        }
        block
    }

    /// `ra_f32_ftz_<name>` on the bits of `args`, the bits of its result.
    fn ee_fpu(&mut self, block: BlockId, name: &str, args: Vec<ValueId>) -> ValueId {
        let ty = crate::state::ee_fpu_type(args.len());
        let args = args.into_iter().map(|v| (Type::I32, Operand::from(v))).collect();
        self.m.b.call(block, ty, Callee::Direct(format!("ra_f32_ftz_{name}")), args, name).expect("an R5900 FPU function has a result")
    }

    /// `ra_f32_ftz_<name>` on the FPU registers `regs`.
    fn ee_on(&mut self, block: BlockId, name: &str, regs: &[u8]) -> ValueId {
        let args = regs.iter().map(|&n| self.fpr(block, n, false)).collect();
        self.ee_fpu(block, name, args)
    }

    /// A single's place in the order of the R5900's values as a signed word: its magnitude,
    /// negated when its sign is set, and zero's for a denormal, so both zeros are one value.
    fn ee_order(&mut self, block: BlockId, bits: ValueId) -> ValueId {
        let exponent = self.m.b.bin(block, BinOp::And, Type::I32, bits, 0x7f80_0000i64, "exp");
        let flushed = self.m.b.icmp(block, ICond::Eq, Type::I32, exponent, 0i64, "flushed");
        let magnitude = self.m.b.bin(block, BinOp::And, Type::I32, bits, 0x7fff_ffffi64, "mag");
        let magnitude = self.m.select(block, flushed, Type::I32, 0i64, magnitude, "mag");
        let negative = self.m.b.icmp(block, ICond::Slt, Type::I32, bits, 0i64, "neg");
        let minus = self.m.b.bin(block, BinOp::Sub, Type::I32, 0i64, magnitude, "minus");
        self.m.select(block, negative, Type::I32, minus, magnitude, "order")
    }

    fn acc(&mut self, block: BlockId) -> ValueId {
        let p = self.m.field_ptr(block, MIPS_ACC, "p.acc");
        self.m.b.load(block, Type::I32, p, "acc")
    }

    fn set_acc(&mut self, block: BlockId, value: ValueId) {
        let p = self.m.field_ptr(block, MIPS_ACC, "p.acc");
        self.m.b.store(block, Type::I32, value, p);
    }

    // endregion

    // region VFPU

    /// The Allegrex's VFPU. `lv.s`, `sv.s`, `lv.q` and `sv.q` move singles and quads between
    /// memory and its registers, `mfv` and `mtv` a single to and from a general register; an
    /// operation on vectors of one to four lanes is vector IR on their lanes, its operands and its
    /// result through the prefixes before it, and one on matrices goes element by element. An
    /// operation whose hardware result is not IEEE's (`vdot`, `vhdp`, `vdet`, the matrix products,
    /// `vocp`, the reciprocals, the roots and the transcendentals) traps with its address, as do
    /// `vsbn`, `vsrt*`, `vsgn`, `vrnd*`, `vrot`, `vwbn`, the conversions to halves, colours and
    /// narrow integers, the control registers, and `lvl.q`, `lvr.q`, `svl.q` and `svr.q`.
    fn vfpu(&mut self, block: BlockId, w: Word, ip: u64) -> BlockId {
        let op = w.0;
        let n = 1 + ((op >> 7) & 1) + ((op >> 14) & 2);
        let (vd, vs, vt) = (op & 0x7f, (op >> 8) & 0x7f, (op >> 16) & 0x7f);
        let lifted = match w.op() {
            // mfv, mtv; the forms of the control registers set bit 7.
            18 if op & 0xff80 == 0 && matches!(w.rs(), 3 | 7) => {
                let p = self.m.vfpu_ptr(block, vd);
                if w.rs() == 3 {
                    let v = self.m.b.load(block, Type::I32, p, "mfv");
                    self.set32(block, w.rt(), v);
                } else {
                    let v = self.reg32(block, w.rt());
                    self.m.b.store(block, Type::I32, v, p);
                }
                true
            }
            // lv.s, sv.s: the register's top two bits in the offset's low two.
            50 | 58 => {
                let addr = self.vfpu_address(block, w);
                let p = self.m.vfpu_ptr(block, ((op >> 16) & 0x1f) | ((op & 3) << 5));
                if w.op() == 50 {
                    let v = self.guest_load(block, Type::I32, addr, "lv");
                    self.m.b.store(block, Type::I32, v, p);
                } else {
                    let v = self.m.b.load(block, Type::I32, p, "sv");
                    self.guest_store(block, Type::I32, v, addr);
                }
                true
            }
            // lv.q, sv.q: a column or, with bit 0 of the offset, a row; bit 1 of `sv.q` writes
            // past a cache the port does not have.
            54 | 62 => {
                let addr = self.vfpu_address(block, w);
                for (k, reg) in (0i64..).zip(vfpu_lanes(((op >> 16) & 0x1f) | ((op & 1) << 5), 4)) {
                    let at = self.m.b.bin(block, BinOp::Add, Type::I32, addr, 4 * k, "lane");
                    let p = self.m.vfpu_ptr(block, reg);
                    if w.op() == 54 {
                        let v = self.guest_load(block, Type::I32, at, "lv");
                        self.m.b.store(block, Type::I32, v, p);
                    } else {
                        let v = self.m.b.load(block, Type::I32, p, "sv");
                        self.guest_store(block, Type::I32, v, at);
                    }
                }
                true
            }
            24 => match (op >> 23) & 7 {
                0 => self.vfpu_binary(block, BinOp::FAdd, n, [vd, vs, vt]),
                1 => self.vfpu_binary(block, BinOp::FSub, n, [vd, vs, vt]),
                7 => self.vfpu_binary(block, BinOp::FDiv, n, [vd, vs, vt]),
                _ => false,
            },
            25 => match (op >> 23) & 7 {
                0 => self.vfpu_binary(block, BinOp::FMul, n, [vd, vs, vt]),
                2 => self.vfpu_scale(block, n, [vd, vs, vt]),
                5 if n == 3 => self.vfpu_cross(block, [vd, vs, vt]),
                _ => false,
            },
            27 => match (op >> 23) & 7 {
                0 => self.vfpu_compare(block, op & 15, n, vs, vt),
                k @ (2 | 3 | 5..=7) => self.vfpu_order(block, k, n, [vd, vs, vt]),
                _ => false,
            },
            52 => self.vfpu4(block, op, n, vd, vs),
            55 => self.vfpu5(block, op, ip),
            60 => self.vfpu_matrix(block, op, n, [vd, vs, vt]),
            // vnop, vsync, vflush: one thread's VFPU has nothing to wait for.
            63 => matches!(op, 0xffff_0000 | 0xffff_0320 | 0xffff_040d),
            _ => false,
        };
        if lifted { block } else { self.unsupported(block, w, ip) }
    }

    /// The address of `lv` and `sv`: the base plus the offset, whose low two bits name the register.
    fn vfpu_address(&mut self, block: BlockId, w: Word) -> ValueId {
        if let Some(address) = self.constant_address(block, w.simm() & !3) {
            return address;
        }
        let base = self.reg32(block, w.rs());
        self.m.b.bin(block, BinOp::Add, Type::I32, base, w.simm() & !3, "addr")
    }

    /// The prefixes an operation takes, `vpfxs`, `vpfxt` and `vpfxd`, as their words set them or,
    /// where none is set, as leaving each lane as it is; taking them clears them. `None` when one
    /// is set that the operation does not take, whose effect on it the lift does not know.
    fn vfpu_prefixes(&mut self, takes: [bool; 3]) -> Option<[u32; 3]> {
        let set = std::mem::take(&mut self.prefix);
        let mut data = [SOURCE_IDENTITY, SOURCE_IDENTITY, 0];
        for ((data, set), takes) in data.iter_mut().zip(set).zip(takes) {
            if let Some((word, _)) = set {
                if !takes {
                    return None;
                }
                *data = word;
            }
        }
        Some(data)
    }

    /// Traps at a prefix no operation of its block took: the operation it is for lies past the
    /// block, where the lift no longer knows it. Whether the block ends there.
    fn vfpu_pending(&mut self, block: BlockId) -> bool {
        let Some(at) = self.prefix.iter().flatten().map(|&(_, at)| at).min() else {
            return false;
        };
        self.prefix = [None; 3];
        if !self.m.b.has_terminator(block) {
            self.warn(format!("{at:#x}: a VFPU prefix whose operation is not in its block"));
            self.m.trap(block, at, trap::INVALID);
        }
        true
    }

    fn vfpu_reg(&mut self, block: BlockId, reg: u32) -> ValueId {
        let p = self.m.vfpu_ptr(block, reg);
        self.m.b.load(block, Type::I32, p, &format!("v{reg}"))
    }

    /// The lanes of the vector `reg` of `n` lanes through the source prefix `prefix`, as the bits
    /// of singles: each lane one of the vector's or a constant, then its magnitude, then negated.
    /// `None` when a lane selects one past the vector's end.
    fn vfpu_source(&mut self, block: BlockId, reg: u32, n: u32, prefix: u32) -> Option<Vec<ValueId>> {
        let raw: Vec<ValueId> = vfpu_lanes(reg, n).into_iter().map(|r| self.vfpu_reg(block, r)).collect();
        let mut lanes = Vec::with_capacity(raw.len());
        for i in 0..n {
            let (select, abs) = ((prefix >> (2 * i)) & 3, (prefix >> (8 + i)) & 1);
            let mut v = if (prefix >> (12 + i)) & 1 == 1 {
                self.m.value_of(block, Type::I32, single(PREFIX_CONSTANTS[(select + 4 * abs) as usize]))
            } else if abs == 1 {
                let v = *raw.get(select as usize)?;
                self.m.b.bin(block, BinOp::And, Type::I32, v, 0x7fff_ffff_i64, "abs")
            } else {
                *raw.get(select as usize)?
            };
            if (prefix >> (16 + i)) & 1 == 1 {
                v = self.m.b.bin(block, BinOp::Xor, Type::I32, v, i64::from(i32::MIN), "neg");
            }
            lanes.push(v);
        }
        Some(lanes)
    }

    /// Writes lanes of single bits to the vector `reg` through the destination prefix `prefix`: a
    /// lane it masks keeps its value, and a lane it saturates is clamped to `[0, 1]` or `[-1, 1]`.
    /// `false`, before any write, for a saturation of `float`-less lanes or of the reserved mode.
    fn vfpu_write(&mut self, block: BlockId, reg: u32, lanes: &[ValueId], prefix: u32, float: bool) -> bool {
        let n = lanes.len() as u32;
        let saturation = |i: u32| (prefix >> (2 * i)) & 3;
        if (0..n).any(|i| saturation(i) == 2 || (saturation(i) != 0 && !float)) {
            return false;
        }
        for ((i, reg), &v) in (0..n).zip(vfpu_lanes(reg, n)).zip(lanes) {
            if (prefix >> (8 + i)) & 1 == 1 {
                continue;
            }
            let v = match saturation(i) {
                0 => v,
                s => self.vfpu_clamp(block, v, s == 3),
            };
            let p = self.m.vfpu_ptr(block, reg);
            self.m.b.store(block, Type::I32, v, p);
        }
        true
    }

    /// A single's bits clamped to `[0, 1]`, which takes `-0` to `0`, or to `[-1, 1]` when
    /// `signed`; a NaN passes as it is.
    fn vfpu_clamp(&mut self, block: BlockId, v: ValueId, signed: bool) -> ValueId {
        let f = self.m.b.cast(block, Cast::Bitcast, Type::I32, v, Type::Float, "sat.f");
        let over = self.vfpu_fcmp(block, FCond::Ogt, Type::Float, f, Operand::Float(1.0));
        let r = self.m.select(block, over, Type::Float, Operand::Float(1.0), f, "sat.hi");
        let (cond, low) = if signed { (FCond::Olt, -1.0) } else { (FCond::Ole, 0.0) };
        let under = self.vfpu_fcmp(block, cond, Type::Float, r, Operand::Float(low));
        let r = self.m.select(block, under, Type::Float, Operand::Float(low), r, "sat");
        self.m.b.cast(block, Cast::Bitcast, Type::Float, r, Type::I32, "sat.b")
    }

    fn vfpu_fcmp(&mut self, block: BlockId, cond: FCond, ty: Type, a: impl Into<Operand>, b: impl Into<Operand>) -> ValueId {
        self.m.b.value(block, Inst::FCmp { cond, ty, lhs: a.into(), rhs: b.into() }, cond.name())
    }

    /// Lanes of single bits as one value of [`vfpu_type`].
    fn vfpu_pack(&mut self, block: BlockId, lanes: &[ValueId]) -> ValueId {
        let n = lanes.len() as u32;
        if n == 1 {
            return self.m.b.cast(block, Cast::Bitcast, Type::I32, lanes[0], Type::Float, "vec");
        }
        let ity = Type::vector(n, Type::I32);
        let mut v = Operand::Undef;
        for (k, &lane) in (0i128..).zip(lanes) {
            let inst = Inst::InsertElement { ty: ity.clone(), vector: v, element: lane.into(), index: Operand::Int(k) };
            v = self.m.b.value(block, inst, "lanes").into();
        }
        self.m.b.cast(block, Cast::Bitcast, ity, v, vfpu_type(n), "vec")
    }

    /// A value of [`vfpu_type`] as its lanes' bits.
    fn vfpu_unpack(&mut self, block: BlockId, v: ValueId, n: u32) -> Vec<ValueId> {
        if n == 1 {
            return vec![self.m.b.cast(block, Cast::Bitcast, Type::Float, v, Type::I32, "bits")];
        }
        let ity = Type::vector(n, Type::I32);
        let bits = self.m.b.cast(block, Cast::Bitcast, vfpu_type(n), v, ity.clone(), "bits");
        (0..n)
            .map(|k| {
                let inst = Inst::ExtractElement { ty: ity.clone(), vector: bits.into(), index: Operand::Int(i128::from(k)) };
                self.m.b.value(block, inst, "lane")
            })
            .collect()
    }

    fn vfpu_shuffle(&mut self, block: BlockId, n: u32, a: ValueId, b: ValueId, mask: Vec<i32>) -> ValueId {
        self.m.b.value(block, Inst::ShuffleVector { ty: vfpu_type(n), a: a.into(), b: b.into(), mask }, "shuffle")
    }

    /// `vadd`, `vsub`, `vmul`, `vdiv`: lane by lane.
    fn vfpu_binary(&mut self, block: BlockId, op: BinOp, n: u32, [vd, vs, vt]: [u32; 3]) -> bool {
        let Some([ps, pt, pd]) = self.vfpu_prefixes([true; 3]) else { return false };
        let (Some(s), Some(t)) = (self.vfpu_source(block, vs, n, ps), self.vfpu_source(block, vt, n, pt)) else { return false };
        let a = self.vfpu_pack(block, &s);
        let b = self.vfpu_pack(block, &t);
        let r = self.m.b.bin(block, op, vfpu_type(n), a, b, "v");
        let lanes = self.vfpu_unpack(block, r, n);
        self.vfpu_write(block, vd, &lanes, pd, true)
    }

    /// `vscl`: each lane times the single `vt`, which no prefix reaches.
    fn vfpu_scale(&mut self, block: BlockId, n: u32, [vd, vs, vt]: [u32; 3]) -> bool {
        let Some([ps, _, pd]) = self.vfpu_prefixes([true, false, true]) else { return false };
        let Some(s) = self.vfpu_source(block, vs, n, ps) else { return false };
        let a = self.vfpu_pack(block, &s);
        let t = self.vfpu_reg(block, vt);
        let b = self.vfpu_pack(block, &vec![t; n as usize]);
        let r = self.m.b.bin(block, BinOp::FMul, vfpu_type(n), a, b, "vscl");
        let lanes = self.vfpu_unpack(block, r, n);
        self.vfpu_write(block, vd, &lanes, pd, true)
    }

    /// `vcrs.t`: the products a cross product pairs, `(s.y t.z, s.z t.x, s.x t.y)`.
    fn vfpu_cross(&mut self, block: BlockId, [vd, vs, vt]: [u32; 3]) -> bool {
        let Some([ps, pt, pd]) = self.vfpu_prefixes([true; 3]) else { return false };
        let (Some(s), Some(t)) = (self.vfpu_source(block, vs, 3, ps), self.vfpu_source(block, vt, 3, pt)) else { return false };
        let a = self.vfpu_pack(block, &s);
        let b = self.vfpu_pack(block, &t);
        let a = self.vfpu_shuffle(block, 3, a, a, vec![1, 2, 0]);
        let b = self.vfpu_shuffle(block, 3, b, b, vec![2, 0, 1]);
        let r = self.m.b.bin(block, BinOp::FMul, vfpu_type(3), a, b, "vcrs");
        let lanes = self.vfpu_unpack(block, r, 3);
        self.vfpu_write(block, vd, &lanes, pd, true)
    }

    /// `vcmp`: the condition `cond` on each lane in bit `i` of the condition bits, whether it holds
    /// on any lane in bit 4 and on every lane in bit 5; the bits of lanes past the vector's keep
    /// their values.
    fn vfpu_compare(&mut self, block: BlockId, cond: u32, n: u32, vs: u32, vt: u32) -> bool {
        let Some([ps, pt, _]) = self.vfpu_prefixes([true, true, false]) else { return false };
        let (Some(s), Some(t)) = (self.vfpu_source(block, vs, n, ps), self.vfpu_source(block, vt, n, pt)) else { return false };
        let mut cc = self.m.value_of(block, Type::I32, 0i64);
        for (i, (&a, &b)) in (0i64..).zip(s.iter().zip(&t)) {
            let c = self.vfpu_condition(block, cond, a, b);
            let bit = self.m.b.cast(block, Cast::ZExt, Type::I1, c, Type::I32, "cc.lane");
            let bit = self.m.b.bin(block, BinOp::Shl, Type::I32, bit, i, "cc.at");
            cc = self.m.b.bin(block, BinOp::Or, Type::I32, cc, bit, "cc");
        }
        let lanes = (1i64 << n) - 1;
        for (cond, against, at) in [(ICond::Ne, 0, 4i64), (ICond::Eq, lanes, 5)] {
            let c = self.m.b.icmp(block, cond, Type::I32, cc, against, "cc.all");
            let bit = self.m.b.cast(block, Cast::ZExt, Type::I1, c, Type::I32, "cc.all");
            let bit = self.m.b.bin(block, BinOp::Shl, Type::I32, bit, at, "cc.at");
            cc = self.m.b.bin(block, BinOp::Or, Type::I32, cc, bit, "cc");
        }
        let p = self.m.vfpu_cc_ptr(block);
        let old = self.m.b.load(block, Type::I32, p, "cc.old");
        let kept = self.m.b.bin(block, BinOp::And, Type::I32, old, !(lanes | 0x30), "cc.kept");
        let cc = self.m.b.bin(block, BinOp::Or, Type::I32, kept, cc, "cc");
        self.m.b.store(block, Type::I32, cc, p);
        true
    }

    /// One lane's condition of `vcmp`: false, the ordered compares (`!=` unordered) and true, then
    /// the tests on `s` alone of zero, NaN, infinity and either, and their negations.
    fn vfpu_condition(&mut self, block: BlockId, cond: u32, a: ValueId, b: ValueId) -> ValueId {
        let fcond = match cond {
            0 | 4 => return self.m.value_of(block, Type::I1, i64::from(cond == 4)),
            1 => FCond::Oeq,
            2 => FCond::Olt,
            3 => FCond::Ole,
            5 => FCond::Une,
            6 => FCond::Oge,
            7 => FCond::Ogt,
            _ => {
                let magnitude = self.m.b.bin(block, BinOp::And, Type::I32, a, 0x7fff_ffff_i64, "mag");
                let (icond, against) = match cond & 3 {
                    0 => (ICond::Eq, 0),
                    1 => (ICond::Ugt, 0x7f80_0000),
                    2 => (ICond::Eq, 0x7f80_0000),
                    _ => (ICond::Uge, 0x7f80_0000),
                };
                let c = self.m.b.icmp(block, icond, Type::I32, magnitude, against, "class");
                return if cond >= 12 { self.m.b.bin(block, BinOp::Xor, Type::I1, c, 1i64, "not") } else { c };
            }
        };
        let fa = self.m.b.cast(block, Cast::Bitcast, Type::I32, a, Type::Float, "s");
        let fb = self.m.b.cast(block, Cast::Bitcast, Type::I32, b, Type::Float, "t");
        self.vfpu_fcmp(block, fcond, Type::Float, fa, fb)
    }

    /// `vmin` and `vmax` (`k` 2 and 3), `vscmp` (5: the sign of `s - t` as a single), `vsge` and
    /// `vslt` (6 and 7: `1` where `s >= t` or `s < t`, else `0`); a NaN compares false.
    fn vfpu_order(&mut self, block: BlockId, k: u32, n: u32, [vd, vs, vt]: [u32; 3]) -> bool {
        let Some([ps, pt, pd]) = self.vfpu_prefixes([true; 3]) else { return false };
        let (Some(s), Some(t)) = (self.vfpu_source(block, vs, n, ps), self.vfpu_source(block, vt, n, pt)) else { return false };
        let mut lanes = Vec::with_capacity(s.len());
        for (&a, &b) in s.iter().zip(&t) {
            if k <= 3 {
                lanes.push(self.vfpu_min_max(block, a, b, k == 3));
                continue;
            }
            let fa = self.m.b.cast(block, Cast::Bitcast, Type::I32, a, Type::Float, "s");
            let fb = self.m.b.cast(block, Cast::Bitcast, Type::I32, b, Type::Float, "t");
            let r = if k == 5 {
                let less = self.vfpu_fcmp(block, FCond::Olt, Type::Float, fa, fb);
                let greater = self.vfpu_fcmp(block, FCond::Ogt, Type::Float, fa, fb);
                let r = self.m.select(block, less, Type::I32, single(-1.0), 0i64, "vscmp");
                self.m.select(block, greater, Type::I32, single(1.0), r, "vscmp")
            } else {
                let c = self.vfpu_fcmp(block, if k == 6 { FCond::Oge } else { FCond::Olt }, Type::Float, fa, fb);
                self.m.select(block, c, Type::I32, single(1.0), 0i64, "vset")
            };
            lanes.push(r);
        }
        self.vfpu_write(block, vd, &lanes, pd, true)
    }

    /// One lane of `vmin` or `vmax`: IEEE's order on finite values, `s` on a tie of `0` and `-0`;
    /// with an infinity or a NaN, the order of the bits as sign and magnitude, where a NaN lies
    /// past the infinity of its sign.
    fn vfpu_min_max(&mut self, block: BlockId, a: ValueId, b: ValueId, max: bool) -> ValueId {
        let fa = self.m.b.cast(block, Cast::Bitcast, Type::I32, a, Type::Float, "s");
        let fb = self.m.b.cast(block, Cast::Bitcast, Type::I32, b, Type::Float, "t");
        let (x, y) = if max { (fa, fb) } else { (fb, fa) };
        let takes_b = self.vfpu_fcmp(block, FCond::Olt, Type::Float, x, y);
        let by_value = self.m.select(block, takes_b, Type::I32, b, a, "minmax");
        let ka = self.vfpu_key(block, a);
        let kb = self.vfpu_key(block, b);
        let (x, y) = if max { (ka, kb) } else { (kb, ka) };
        let takes_b = self.m.b.icmp(block, ICond::Slt, Type::I32, x, y, "minmax.bits");
        let by_bits = self.m.select(block, takes_b, Type::I32, b, a, "minmax");
        let mut special = self.m.value_of(block, Type::I1, 0i64);
        for v in [a, b] {
            let exponent = self.m.b.bin(block, BinOp::And, Type::I32, v, 0x7f80_0000_i64, "exp");
            let c = self.m.b.icmp(block, ICond::Eq, Type::I32, exponent, 0x7f80_0000_i64, "special");
            special = self.m.b.bin(block, BinOp::Or, Type::I1, special, c, "special");
        }
        self.m.select(block, special, Type::I32, by_bits, by_value, "minmax")
    }

    /// A single's bits as a signed integer in the order of sign and magnitude.
    fn vfpu_key(&mut self, block: BlockId, v: ValueId) -> ValueId {
        let flipped = self.m.b.bin(block, BinOp::Xor, Type::I32, v, 0x7fff_ffff_i64, "key.neg");
        let negative = self.m.b.icmp(block, ICond::Slt, Type::I32, v, 0i64, "key.sign");
        self.m.select(block, negative, Type::I32, flipped, v, "key")
    }

    /// The `0xd0` group: the moves, the constants, the butterflies, the conversions between
    /// singles and words, and the conditional move.
    fn vfpu4(&mut self, block: BlockId, op: u32, n: u32, vd: u32, vs: u32) -> bool {
        let sub = (op >> 16) & 0x1f;
        match (op >> 21) & 0x1f {
            0 => match sub {
                0..=2 | 4 | 5 => self.vfpu_unary(block, sub, n, vd, vs),
                // vidt: the row of an identity matrix the register's column names.
                3 if n == 2 || n == 4 => {
                    let one = (vd & (n - 1)) as usize;
                    let lanes: Vec<i64> = (0..n as usize).map(|i| if i == one { single(1.0) } else { 0 }).collect();
                    self.vfpu_constants(block, vd, &lanes)
                }
                6 | 7 => self.vfpu_constants(block, vd, &vec![single(if sub == 7 { 1.0 } else { 0.0 }); n as usize]),
                _ => false,
            },
            // vbfy1, vbfy2.
            2 if sub == 2 || sub == 3 => self.vfpu_butterfly(block, sub == 3, n, vd, vs),
            // vcst.
            3 => VCST.get(sub as usize).is_some_and(|&c| self.vfpu_constants(block, vd, &vec![single(c); n as usize])),
            16..=19 => self.vfpu_to_int(block, op, n, vd, vs),
            20 => self.vfpu_from_int(block, sub, n, vd, vs),
            21 => self.vfpu_cmov(block, op, n, vd, vs),
            _ => false,
        }
    }

    /// `vmov`, `vabs`, `vneg` on the bits, and `vsat0`, `vsat1` as the destination prefix clamps.
    fn vfpu_unary(&mut self, block: BlockId, sub: u32, n: u32, vd: u32, vs: u32) -> bool {
        let Some([ps, _, pd]) = self.vfpu_prefixes([true, false, true]) else { return false };
        let Some(s) = self.vfpu_source(block, vs, n, ps) else { return false };
        let lanes: Vec<ValueId> = s
            .into_iter()
            .map(|v| match sub {
                0 => v,
                1 => self.m.b.bin(block, BinOp::And, Type::I32, v, 0x7fff_ffff_i64, "vabs"),
                2 => self.m.b.bin(block, BinOp::Xor, Type::I32, v, i64::from(i32::MIN), "vneg"),
                _ => self.vfpu_clamp(block, v, sub == 5),
            })
            .collect();
        self.vfpu_write(block, vd, &lanes, pd, true)
    }

    /// Constant lanes, the bits of singles, through the destination prefix.
    fn vfpu_constants(&mut self, block: BlockId, vd: u32, bits: &[i64]) -> bool {
        let Some([_, _, pd]) = self.vfpu_prefixes([false, false, true]) else { return false };
        let lanes: Vec<ValueId> = bits.iter().map(|&b| self.m.value_of(block, Type::I32, b)).collect();
        self.vfpu_write(block, vd, &lanes, pd, true)
    }

    /// `vbfy1`, the sum and the difference of each pair of lanes, and `vbfy2`, of each lane of a
    /// quad's low half and the lane of its high half under it.
    fn vfpu_butterfly(&mut self, block: BlockId, halves: bool, n: u32, vd: u32, vs: u32) -> bool {
        if n != 4 && (halves || n != 2) {
            return false;
        }
        let Some([ps, _, pd]) = self.vfpu_prefixes([true, false, true]) else { return false };
        let Some(s) = self.vfpu_source(block, vs, n, ps) else { return false };
        let (first, second, take) = match (halves, n) {
            (true, _) => (vec![0, 1, 0, 1], vec![2, 3, 2, 3], vec![0, 1, 6, 7]),
            (false, 2) => (vec![0, 0], vec![1, 1], vec![0, 3]),
            _ => (vec![0, 0, 2, 2], vec![1, 1, 3, 3], vec![0, 5, 2, 7]),
        };
        let v = self.vfpu_pack(block, &s);
        let a = self.vfpu_shuffle(block, n, v, v, first);
        let b = self.vfpu_shuffle(block, n, v, v, second);
        let sum = self.m.b.bin(block, BinOp::FAdd, vfpu_type(n), a, b, "vbfy.sum");
        let difference = self.m.b.bin(block, BinOp::FSub, vfpu_type(n), a, b, "vbfy.diff");
        let r = self.vfpu_shuffle(block, n, sum, difference, take);
        let lanes = self.vfpu_unpack(block, r, n);
        self.vfpu_write(block, vd, &lanes, pd, true)
    }

    /// `vf2in`, `vf2iz`, `vf2iu`, `vf2id`: each lane times `2^scale`, rounded to nearest, toward
    /// zero, up or down, to a word that saturates; a NaN gives the largest.
    fn vfpu_to_int(&mut self, block: BlockId, op: u32, n: u32, vd: u32, vs: u32) -> bool {
        let Some([ps, _, pd]) = self.vfpu_prefixes([true, false, true]) else { return false };
        let Some(s) = self.vfpu_source(block, vs, n, ps) else { return false };
        let rounding = ["roundeven", "trunc", "ceil", "floor"][((op >> 21) & 3) as usize];
        let scale = 2f64.powi(((op >> 16) & 0x1f) as i32);
        let mut lanes = Vec::with_capacity(s.len());
        for v in s {
            let f = self.m.b.cast(block, Cast::Bitcast, Type::I32, v, Type::Float, "s");
            let wide = self.m.b.cast(block, Cast::FPExt, Type::Float, f, Type::Double, "s.d");
            let scaled = self.m.b.bin(block, BinOp::FMul, Type::Double, wide, Operand::Float(scale), "scaled");
            let r = self.m.intrinsic(block, &format!("llvm.{rounding}.f64"), Type::Double, vec![(Type::Double, scaled.into())], "rounded");
            let i = self.m.intrinsic(block, "llvm.fptosi.sat.i32.f64", Type::I32, vec![(Type::Double, r.into())], "int");
            let nan = self.vfpu_fcmp(block, FCond::Uno, Type::Double, r, r);
            lanes.push(self.m.select(block, nan, Type::I32, i64::from(i32::MAX), i, "vf2i"));
        }
        self.vfpu_write(block, vd, &lanes, pd, false)
    }

    /// `vi2f`: each lane a word, converted to the nearest single and times `2^-scale`.
    fn vfpu_from_int(&mut self, block: BlockId, scale: u32, n: u32, vd: u32, vs: u32) -> bool {
        let Some([_, _, pd]) = self.vfpu_prefixes([false, false, true]) else { return false };
        let factor = 2f64.powi(-(scale as i32));
        let mut lanes = Vec::with_capacity(n as usize);
        for reg in vfpu_lanes(vs, n) {
            let v = self.vfpu_reg(block, reg);
            let f = self.m.b.cast(block, Cast::SIToFP, Type::I32, v, Type::Float, "vi2f");
            let r = self.m.b.bin(block, BinOp::FMul, Type::Float, f, Operand::Float(factor), "vi2f");
            lanes.push(self.m.b.cast(block, Cast::Bitcast, Type::Float, r, Type::I32, "bits"));
        }
        self.vfpu_write(block, vd, &lanes, pd, true)
    }

    /// `vcmovt` and `vcmovf`: the lanes of `vs` where condition bit `imm` is set (or clear), or
    /// with `imm` 6 each lane where its own bit is; the others keep `vd`'s.
    fn vfpu_cmov(&mut self, block: BlockId, op: u32, n: u32, vd: u32, vs: u32) -> bool {
        let (imm, want) = ((op >> 16) & 7, i64::from((op >> 19) & 1 == 0));
        if imm == 7 {
            return false;
        }
        let Some([ps, _, _]) = self.vfpu_prefixes([true, false, false]) else { return false };
        let Some(s) = self.vfpu_source(block, vs, n, ps) else { return false };
        let old: Vec<ValueId> = vfpu_lanes(vd, n).into_iter().map(|r| self.vfpu_reg(block, r)).collect();
        let p = self.m.vfpu_cc_ptr(block);
        let cc = self.m.b.load(block, Type::I32, p, "cc");
        let mut lanes = Vec::with_capacity(s.len());
        for (i, (&new, &old)) in (0i64..).zip(s.iter().zip(&old)) {
            let at = if imm == 6 { i } else { i64::from(imm) };
            let bit = self.m.b.bin(block, BinOp::LShr, Type::I32, cc, at, "cc.at");
            let bit = self.m.b.bin(block, BinOp::And, Type::I32, bit, 1i64, "cc.bit");
            let c = self.m.b.icmp(block, ICond::Eq, Type::I32, bit, want, "moves");
            lanes.push(self.m.select(block, c, Type::I32, new, old, "vcmov"));
        }
        self.vfpu_write(block, vd, &lanes, 0, true)
    }

    /// The prefixes (`vpfxs`, `vpfxt`, `vpfxd`), which the next operation takes, and `viim.s` and
    /// `vfim.s`, a single from a 16-bit integer or a half.
    fn vfpu5(&mut self, block: BlockId, op: u32, ip: u64) -> bool {
        let k = (op >> 23) & 7;
        if k < 6 {
            self.prefix[(k / 2) as usize] = Some((op & 0x00ff_ffff, ip));
            return true;
        }
        if self.vfpu_prefixes([false; 3]).is_none() {
            return false;
        }
        let imm = op as u16;
        let value = if k == 6 { f32::from(imm as i16) } else { half_to_single(imm) };
        let p = self.m.vfpu_ptr(block, (op >> 16) & 0x7f);
        self.m.b.store(block, Type::I32, single(value), p);
        true
    }

    /// The `0xf0` group's element-wise matrix operations: `vmscl` (times the single `vt`),
    /// `vmmov`, `vmidt`, `vmzero` and `vmone`, each row a vector; no prefix reaches them.
    fn vfpu_matrix(&mut self, block: BlockId, op: u32, n: u32, [vd, vs, vt]: [u32; 3]) -> bool {
        let form = ((op >> 23) & 7, (op >> 21) & 3, (op >> 16) & 0x1f);
        if n == 1 || !matches!(form, (4, ..) | (7, 0, 0 | 3 | 6 | 7)) || self.vfpu_prefixes([false; 3]).is_none() {
            return false;
        }
        let size = n as usize;
        let values: Vec<ValueId> = match form {
            (4, ..) | (7, 0, 0) => {
                let source: Vec<ValueId> = vfpu_matrix_regs(vs, n).into_iter().map(|r| self.vfpu_reg(block, r)).collect();
                if form.0 == 4 {
                    let t = self.vfpu_reg(block, vt);
                    let factor = self.vfpu_pack(block, &vec![t; size]);
                    let mut scaled = Vec::with_capacity(source.len());
                    for row in source.chunks(size) {
                        let v = self.vfpu_pack(block, row);
                        let r = self.m.b.bin(block, BinOp::FMul, vfpu_type(n), v, factor, "vmscl");
                        scaled.extend(self.vfpu_unpack(block, r, n));
                    }
                    scaled
                } else {
                    source
                }
            }
            (.., sub) => (0..size * size)
                .map(|e| {
                    let one = sub == 7 || (sub == 3 && e / size == e % size);
                    self.m.value_of(block, Type::I32, if one { single(1.0) } else { 0 })
                })
                .collect(),
        };
        for (reg, v) in vfpu_matrix_regs(vd, n).into_iter().zip(values) {
            let p = self.m.vfpu_ptr(block, reg);
            self.m.b.store(block, Type::I32, v, p);
        }
        true
    }

    // endregion
}

/// A source prefix that leaves each lane as it is: lane `i` selects lane `i`.
const SOURCE_IDENTITY: u32 = 0xe4;

/// The constants a source prefix gives a lane, by its selector and, as bit 2, its magnitude bit.
const PREFIX_CONSTANTS: [f32; 8] = [0.0, 1.0, 2.0, 0.5, 3.0, 1.0 / 3.0, 0.25, 1.0 / 6.0];

/// The constants of `vcst`, by its index.
const VCST: [f32; 20] = [
    0.0,
    f32::MAX,
    std::f32::consts::SQRT_2,
    std::f32::consts::FRAC_1_SQRT_2,
    std::f32::consts::FRAC_2_SQRT_PI,
    std::f32::consts::FRAC_2_PI,
    std::f32::consts::FRAC_1_PI,
    std::f32::consts::FRAC_PI_4,
    std::f32::consts::FRAC_PI_2,
    std::f32::consts::PI,
    std::f32::consts::E,
    std::f32::consts::LOG2_E,
    std::f32::consts::LOG10_E,
    std::f32::consts::LN_2,
    std::f32::consts::LN_10,
    std::f32::consts::TAU,
    std::f32::consts::FRAC_PI_6,
    std::f32::consts::LOG10_2,
    std::f32::consts::LOG2_10,
    0.866_025_403_784_438_6_f64 as f32,
];

/// The bits of a single, as the operand of an `i32`.
fn single(value: f32) -> i64 {
    i64::from(value.to_bits() as i32)
}

/// The type of `n` single lanes: a float for one.
fn vfpu_type(n: u32) -> Type {
    if n == 1 { Type::Float } else { Type::vector(n, Type::Float) }
}

/// The registers of the `n` lanes of the VFPU vector `reg`: its seven bits name a matrix (bits 2
/// to 4), a column (bits 0 and 1) and the row of the first lane (bits 5 and 6, a pair's and a
/// quad's from bit 6 alone, a triple's its row 0 or 1); bit 5 of a vector longer than one turns it
/// into a row, its lanes along the columns. Register `r` of matrix `m` at column `c` is
/// `m * 4 + c + r * 32`, the number of the single there.
fn vfpu_lanes(reg: u32, n: u32) -> Vec<u32> {
    let (matrix, column) = ((reg >> 2) & 7, reg & 3);
    let (row, transposed) = match n {
        1 => ((reg >> 5) & 3, false),
        3 => ((reg >> 6) & 1, reg & 0x20 != 0),
        _ => ((reg >> 5) & 2, reg & 0x20 != 0),
    };
    (0..n)
        .map(|i| {
            let along = (row + i) & 3;
            matrix * 4 + if transposed { along + column * 32 } else { column + along * 32 }
        })
        .collect()
}

/// The registers of the `n` by `n` VFPU matrix `reg`, row by row, its rows read as
/// [`vfpu_lanes`] reads a vector's start, and bit 5 transposing it.
fn vfpu_matrix_regs(reg: u32, n: u32) -> Vec<u32> {
    let (matrix, column, transposed) = ((reg >> 2) & 7, reg & 3, reg & 0x20 != 0);
    let row = if n == 3 { (reg >> 6) & 1 } else { (reg >> 5) & 2 };
    let mut regs = Vec::with_capacity((n * n) as usize);
    for i in 0..n {
        for j in 0..n {
            let (r, c) = ((row + i) & 3, (column + j) & 3);
            regs.push(matrix * 4 + if transposed { r + c * 32 } else { c + r * 32 });
        }
    }
    regs
}

/// A half's value as a single: its exponent rebased, a subnormal's exact value, an infinity and
/// a NaN with the NaN's payload.
fn half_to_single(h: u16) -> f32 {
    let sign = u32::from(h >> 15) << 31;
    let (exponent, fraction) = (u32::from((h >> 10) & 0x1f), u32::from(h & 0x3ff));
    let bits = match exponent {
        0 => (f32::from(h & 0x3ff) * 2f32.powi(-24)).to_bits(),
        31 => 0x7f80_0000 | (fraction << 13),
        _ => ((exponent + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(sign | bits)
}

/// The condition codes' bits in the FCSR: `cc0` at 23, `cc1` to `cc7` at 25 to 31.
const FCC_BITS: i64 = 0xfe80_0000_u32 as i32 as i64;

fn fcc_bit(cc: i64) -> i64 {
    if cc == 0 { 23 } else { 24 + cc }
}

/// The lanes of a vector type; one of a scalar.
fn ty_lanes(ty: &Type) -> u32 {
    if let Type::Vector(n, _) = ty { *n } else { 1 }
}

/// The integer and the float type of a single or a double.
fn float_types(double: bool) -> (Type, Type) {
    if double { (Type::I64, Type::Double) } else { (Type::I32, Type::Float) }
}

/// Builds the wrapper of an import for o32: the four words of `a0..a3` and the four the caller
/// left past their home slots on its stack go to the import as the adapter's eight integers, and
/// the word of its result lands in `v0`, sign-extended as a 32-bit result is.
pub fn import_wrapper(symbol: &str, x87: crate::x87::X87Unit, isa: Isa) -> ra_asm_ir::Function {
    let name = crate::import_wrapper_name(symbol, false);
    let mut b = FunctionBuilder::new(&name, FnType::new(Type::Void, vec![Type::Ptr]), &["state"]);
    b.set_linkage(ra_asm_ir::Linkage::Internal);
    let state = b.param(0);
    let block = b.block("entry");
    let mut m = Machine { b: &mut b, state, bits: 32, x87, isa };
    let mut args = Vec::with_capacity(8);
    for n in 4..8 {
        let p = m.gpr_ptr(block, n);
        let v = m.b.load(block, Type::I64, p, "arg");
        args.push((Type::I64, v.into()));
    }
    let p = m.gpr_ptr(block, 29);
    let sp = m.b.load(block, Type::I64, p, "sp");
    for slot in 4..8i64 {
        let addr = m.b.bin(block, BinOp::Add, Type::I64, sp, slot * 4, "arg.p");
        let addr = m.b.cast(block, Cast::Trunc, Type::I64, addr, Type::I32, "arg.w");
        let v = m.load(block, Type::I32, addr, "arg");
        let v = m.b.cast(block, Cast::SExt, Type::I32, v, Type::I64, "arg.x");
        args.push((Type::I64, v.into()));
    }
    let result = m.b.call(block, crate::state::import_adapter_type(), Callee::Direct(symbol.to_owned()), args, "ret");
    if let Some(result) = result {
        let word = m.b.cast(block, Cast::Trunc, Type::I64, result, Type::I32, "v0.w");
        let v0 = m.b.cast(block, Cast::SExt, Type::I32, word, Type::I64, "v0");
        let p = m.gpr_ptr(block, 2);
        m.b.store(block, Type::I64, v0, p);
    }
    b.terminate(block, Terminator::Ret(None));
    b.finish()
}
