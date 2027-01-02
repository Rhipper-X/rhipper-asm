//! The lift of a console's 64-bit PowerPC code a function at a time, for a run that counts.
//!
//! [`super::lift`] writes a whole program as one function over a state of slots and a memory
//! that is one stretch. A console's run has neither: its processor is the record its interpreter
//! works on ([`Layout`] says where each register is in it), its memory is pages found through a
//! table, its code is loaded a module at a time, and its threads are given a count of
//! instructions to run and give way when it is spent. So this lift is of one function of the
//! code, over that record and that table, and it counts:
//!
//! - A piece ([`piece`]) is the code reached from an address without a call: its blocks, each
//!   from a place something branches to up to the next branch. The function made of it is given
//!   the processor, starts at the block the program counter names, and returns when the thread
//!   leaves the piece: [`ON`] with the counter where it goes on (a call, a return, a branch out),
//!   [`CALL`] after an `sc`, the counter past it, and [`ONE`] where the run's interpreter must
//!   run the one instruction at the counter.
//! - Each block adds its count of instructions to the processor's before it runs, and returns
//!   [`ONE`] with nothing done where that would pass the limit the processor holds: the
//!   interpreter runs the few that are left of the thread's turn. A thread runs the same
//!   instructions either way and is cut off at the same one.
//! - Whatever a block does not do itself it leaves to the interpreter the same way, with the
//!   count set back to what did run: an instruction this lift has not, an address whose page is
//!   not mapped or that lies over two pages, a trap whose condition holds.
//!
//! What an instruction does is what the console's interpreter does, to the bit: the result of a
//! division by zero, the number a float operation makes of nothing, the vector unit's saturation.

use std::collections::{BTreeMap, BTreeSet};

use ra_asm_ir::{
    BinOp, BlockId, CallConv, Callee, Cast, Declaration, FCond, FnType, Function, FunctionBuilder, ICond, Inst, Operand, Terminator, Type,
    ValueId,
};

/// How a piece's function returns: the thread goes on at the counter; the interpreter runs the
/// instruction at the counter; the thread calls the kernel.
pub const ON: u32 = 0;
pub const ONE: u32 = 1;
pub const CALL: u32 = 2;

/// Where the parts of the processor's record are, in bytes from its start. The general registers
/// and `lr`, `ctr`, the time base, the reservation's value, `steps` and `limit` are doublewords;
/// the floats are doubles; a vector register is its sixteen bytes as memory has them; `pc`, `cr`,
/// `fpscr`, `vscr`, `vrsave` and the reservation's address are words; `so`, `ov`, `ca`, the
/// count of `xer` and whether a reservation holds are bytes; `pages` is the address of a table
/// of the address of each 64 KiB page's bytes, zero for a page that is not mapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub r: u64,
    pub f: u64,
    pub v: u64,
    pub pc: u64,
    pub lr: u64,
    pub ctr: u64,
    pub cr: u64,
    pub so: u64,
    pub ov: u64,
    pub ca: u64,
    pub count: u64,
    pub fpscr: u64,
    pub vscr: u64,
    pub vrsave: u64,
    pub time: u64,
    pub reserved: u64,
    pub reserved_at: u64,
    pub reserved_value: u64,
    pub steps: u64,
    pub limit: u64,
    pub pages: u64,
}

/// A function of the code, lifted.
pub struct Piece {
    /// The addresses a thread may enter it at: the starts of its blocks.
    pub heads: Vec<u64>,
    /// The code it covers: each a start and a count of bytes.
    pub covers: Vec<(u64, u64)>,
    /// The functions it calls and jumps to by their addresses.
    pub calls: Vec<u64>,
    /// `i32 (ptr processor)`.
    pub function: Function,
    /// The intrinsics it calls.
    pub declarations: Vec<Declaration>,
    /// The instructions in it this lift has not, which the interpreter runs.
    pub left: Vec<u32>,
}

const I1: Type = Type::I1;
const I8: Type = Type::I8;
const I32: Type = Type::I32;
const I64: Type = Type::I64;
const I128: Type = Type::I128;
const F32: Type = Type::Float;
const F64: Type = Type::Double;

/// The bits of a page's size, and what a float operation makes of nothing.
const PAGE_BITS: u32 = 16;
const NAN: u64 = 0x7ff8_0000_0000_0000;
const QUIET: u64 = 0x0008_0000_0000_0000;

fn int(value: u64) -> Operand {
    Operand::Int(i128::from(value))
}

fn signed(value: i64) -> Operand {
    Operand::Int(i128::from(value))
}

/// The mask of a rotate: the bits from `begin` to `end`, bit 0 the highest, round the doubleword
/// when `begin` is after `end`.
fn mask(begin: u32, end: u32) -> u64 {
    let (from, to) = (u64::MAX >> begin, u64::MAX << (63 - end));
    if begin <= end { from & to } else { from | to }
}

/// How an instruction passes control on: whether the next one may run after it, where else it
/// may go within the code, and whether it is a transfer at all.
struct Flow {
    falls: bool,
    target: Option<u64>,
    links: bool,
    ends: bool,
}

fn flow(w: u32, at: u64) -> Flow {
    let links = w & 1 != 0;
    let always = w >> 21 & 0x14 == 0x14;
    match w >> 26 {
        18 => {
            let offset = (i64::from((w & 0x03ff_fffc) as i32) << 38 >> 38) as u64;
            let target = if w & 2 != 0 { offset } else { at.wrapping_add(offset) } & 0xffff_ffff;
            Flow { falls: links, target: Some(target), links, ends: true }
        }
        16 => {
            let offset = i64::from(w as i16 & !3) as u64;
            let target = if w & 2 != 0 { offset } else { at.wrapping_add(offset) } & 0xffff_ffff;
            Flow { falls: links || !always, target: Some(target), links, ends: true }
        }
        17 => Flow { falls: true, target: None, links: false, ends: true },
        19 if matches!(w >> 1 & 0x3ff, 16 | 528) => {
            let always = if w >> 1 & 0x3ff == 16 { always } else { w >> 21 & 0x10 != 0 };
            Flow { falls: links || !always, target: None, links, ends: true }
        }
        _ => Flow { falls: true, target: None, links: false, ends: false },
    }
}

struct Lift<'a> {
    b: FunctionBuilder,
    lay: &'a Layout,
    ppu: ValueId,
    entry: BlockId,
    block: BlockId,
    /// The blocks that leave the instruction at an index of the block being lifted to the
    /// interpreter; they are filled once the block's count is known.
    bails: Vec<(BlockId, u64)>,
    index: u64,
    /// Thirty-two bytes on the stack, for the instructions that pick bytes by a number.
    scratch: Option<ValueId>,
    /// Whether a vector instruction kept a value within its limits.
    over: Option<Operand>,
    declarations: BTreeMap<String, FnType>,
}

impl Lift<'_> {
    // region The record

    fn place(&mut self, offset: u64) -> ValueId {
        self.b.gep(self.block, I8, self.ppu, vec![(I64, int(offset))], "at")
    }

    fn get(&mut self, ty: Type, offset: u64) -> Operand {
        let at = self.place(offset);
        self.b.value(self.block, Inst::Load { ty, ptr: at.into(), align: 1, volatile: false }, "r").into()
    }

    fn put(&mut self, ty: Type, offset: u64, value: impl Into<Operand>) {
        let at = self.place(offset);
        self.b.push(self.block, Inst::Store { ty, value: value.into(), ptr: at.into(), align: 1, volatile: false }, "");
    }

    /// A part of the record narrower than a doubleword, as one.
    fn narrow(&mut self, bits: u16, offset: u64) -> Operand {
        let value = self.get(Type::Int(bits), offset);
        self.b.cast(self.block, Cast::ZExt, Type::Int(bits), value, I64, "wide").into()
    }

    fn put_narrow(&mut self, bits: u16, offset: u64, value: Operand) {
        let value = self.b.cast(self.block, Cast::Trunc, I64, value, Type::Int(bits), "narrow");
        self.put(Type::Int(bits), offset, value);
    }

    fn r(&mut self, n: u32) -> Operand {
        self.get(I64, self.lay.r + 8 * u64::from(n))
    }

    fn set_r(&mut self, n: u32, value: impl Into<Operand>) {
        self.put(I64, self.lay.r + 8 * u64::from(n), value);
    }

    /// A base register, which reads as zero when it is the first.
    fn base(&mut self, n: u32) -> Operand {
        if n == 0 { int(0) } else { self.r(n) }
    }

    fn cr(&mut self) -> Operand {
        self.narrow(32, self.lay.cr)
    }

    fn set_cr(&mut self, value: Operand) {
        self.put_narrow(32, self.lay.cr, value);
    }

    /// One of the flags kept as a byte, as zero or one.
    fn flag(&mut self, offset: u64) -> Operand {
        self.narrow(8, offset)
    }

    fn set_flag(&mut self, offset: u64, is: Operand) {
        let byte = self.b.cast(self.block, Cast::ZExt, I1, is, I8, "flag");
        self.put(I8, offset, byte);
    }

    // endregion

    // region Values

    fn bin(&mut self, op: BinOp, a: impl Into<Operand>, b: impl Into<Operand>) -> Operand {
        self.b.bin(self.block, op, I64, a, b, "v").into()
    }

    fn bin_of(&mut self, ty: Type, op: BinOp, a: impl Into<Operand>, b: impl Into<Operand>) -> Operand {
        self.b.bin(self.block, op, ty, a, b, "v").into()
    }

    fn not(&mut self, a: Operand) -> Operand {
        self.bin(BinOp::Xor, a, signed(-1))
    }

    fn cmp(&mut self, cond: ICond, a: impl Into<Operand>, b: impl Into<Operand>) -> Operand {
        self.b.icmp(self.block, cond, I64, a, b, "is").into()
    }

    fn select(&mut self, is: Operand, then: impl Into<Operand>, els: impl Into<Operand>) -> Operand {
        self.b.select(self.block, is, I64, then, els, "v").into()
    }

    fn select_of(&mut self, ty: Type, is: Operand, then: impl Into<Operand>, els: impl Into<Operand>) -> Operand {
        self.b.select(self.block, is, ty, then, els, "v").into()
    }

    fn any(&mut self, a: Operand, b: Operand) -> Operand {
        self.bin_of(I1, BinOp::Or, a, b)
    }

    fn both(&mut self, a: Operand, b: Operand) -> Operand {
        self.bin_of(I1, BinOp::And, a, b)
    }

    fn cast(&mut self, cast: Cast, from: Type, value: Operand, to: Type) -> Operand {
        self.b.cast(self.block, cast, from, value, to, "c").into()
    }

    /// A condition as zero or one.
    fn bit(&mut self, is: Operand) -> Operand {
        self.cast(Cast::ZExt, I1, is, I64)
    }

    /// The low `bits` of a doubleword, with the rest zero.
    fn low(&mut self, value: Operand, bits: u32) -> Operand {
        if bits >= 64 { value } else { self.bin(BinOp::And, value, int((1u64 << bits) - 1)) }
    }

    /// The low `bits` of a doubleword, with their sign through the rest.
    fn sign(&mut self, value: Operand, bits: u32) -> Operand {
        if bits >= 64 {
            return value;
        }
        let narrow = self.cast(Cast::Trunc, I64, value, Type::Int(bits as u16));
        self.cast(Cast::SExt, Type::Int(bits as u16), narrow, I64)
    }

    fn intrinsic(&mut self, name: &str, ret: Type, args: Vec<(Type, Operand)>) -> Operand {
        let ty = FnType::new(ret, args.iter().map(|(ty, _)| ty.clone()).collect());
        self.declarations.entry(name.to_owned()).or_insert_with(|| ty.clone());
        self.b.call(self.block, ty, Callee::Direct(name.to_owned()), args, "v").expect("an intrinsic with a value").into()
    }

    /// The bytes of the low `size` bytes of a doubleword turned round, the rest zero.
    fn swap(&mut self, size: u32, value: Operand) -> Operand {
        if size == 1 {
            return value;
        }
        let ty = Type::Int(8 * size as u16);
        let narrow = if size == 8 { value } else { self.cast(Cast::Trunc, I64, value, ty.clone()) };
        let turned = self.intrinsic(&format!("llvm.bswap.i{}", 8 * size), ty.clone(), vec![(ty.clone(), narrow)]);
        if size == 8 { turned } else { self.cast(Cast::ZExt, ty, turned, I64) }
    }

    fn rotate(&mut self, bits: u32, value: Operand, by: Operand) -> Operand {
        let ty = Type::Int(bits as u16);
        let (value, by) = if bits == 64 {
            (value, by)
        } else {
            (self.cast(Cast::Trunc, I64, value, ty.clone()), self.cast(Cast::Trunc, I64, by, ty.clone()))
        };
        let name = format!("llvm.fshl.i{bits}");
        let turned = self.intrinsic(&name, ty.clone(), vec![(ty.clone(), value.clone()), (ty.clone(), value), (ty.clone(), by)]);
        if bits == 64 { turned } else { self.cast(Cast::ZExt, ty, turned, I64) }
    }

    // endregion

    // region The condition register

    fn field(&mut self, n: u32, bits: Operand) {
        let shift = 28 - 4 * n;
        let cr = self.cr();
        let kept = self.bin(BinOp::And, cr, int(u64::from(!(0xfu32 << shift))));
        let placed = self.bin(BinOp::Shl, bits, int(u64::from(shift)));
        let cr = self.bin(BinOp::Or, kept, placed);
        self.set_cr(cr);
    }

    /// Two doublewords compared into a field, with the summary overflow.
    fn compare(&mut self, n: u32, is_signed: bool, a: Operand, b: Operand) {
        let (less, greater) = if is_signed { (ICond::Slt, ICond::Sgt) } else { (ICond::Ult, ICond::Ugt) };
        let (less, greater) = (self.cmp(less, a.clone(), b.clone()), self.cmp(greater, a, b));
        let rest = self.select(greater, int(4), int(2));
        let bits = self.select(less, int(8), rest);
        let so = self.flag(self.lay.so);
        let bits = self.bin(BinOp::Or, bits, so);
        self.field(n, bits);
    }

    fn record(&mut self, value: Operand) {
        self.compare(0, true, value, int(0));
    }

    fn overflow(&mut self, yes: Operand) {
        self.set_flag(self.lay.ov, yes.clone());
        let so = self.flag(self.lay.so);
        let yes = self.bit(yes);
        let so = self.bin(BinOp::Or, so, yes);
        self.put_narrow(8, self.lay.so, so);
    }

    // endregion

    // region Leaving

    /// Returns, the counter at `pc`.
    fn leave(&mut self, pc: Operand, how: u32) {
        self.put_narrow(32, self.lay.pc, pc);
        self.b.terminate(self.block, Terminator::Ret(Some((I32, int(u64::from(how))))));
    }

    /// The block that leaves the instruction being lifted to the interpreter.
    fn bail(&mut self) -> BlockId {
        if let Some(&(block, index)) = self.bails.last() {
            if index == self.index {
                return block;
            }
        }
        let block = self.b.block("bail");
        self.bails.push((block, self.index));
        block
    }

    /// Goes on only where `is` holds; the interpreter runs the instruction otherwise.
    fn only(&mut self, is: Operand) {
        let (on, bail) = (self.b.block("on"), self.bail());
        self.b.terminate(self.block, Terminator::CondBr { cond: is, then: on, els: bail });
        self.block = on;
    }

    // endregion

    // region Memory

    /// Where the `size` bytes at an address are on the host, which are in one page that is mapped.
    fn pointer(&mut self, address: Operand, size: u64) -> ValueId {
        let address = self.low(address, 32);
        let page = self.bin(BinOp::LShr, address.clone(), int(u64::from(PAGE_BITS)));
        let pages = self.get(I64, self.lay.pages);
        let slot = self.bin(BinOp::Shl, page, int(3));
        let slot = self.bin(BinOp::Add, pages, slot);
        let slot = self.b.cast(self.block, Cast::IntToPtr, I64, slot, Type::Ptr, "slot");
        let top: Operand = self.b.value(self.block, Inst::Load { ty: I64, ptr: slot.into(), align: 8, volatile: false }, "top").into();
        let within = self.bin(BinOp::And, address, int((1 << PAGE_BITS) - 1));
        let mut is = self.cmp(ICond::Ne, top.clone(), int(0));
        if size > 1 {
            let fits = self.cmp(ICond::Ule, within.clone(), int((1 << PAGE_BITS) - size));
            is = self.both(is, fits);
        }
        self.only(is);
        let at = self.bin(BinOp::Add, top, within);
        self.b.cast(self.block, Cast::IntToPtr, I64, at, Type::Ptr, "pointer")
    }

    /// What is at `address`, `size` bytes, the highest first, without its sign.
    fn load(&mut self, size: u32, address: Operand) -> Operand {
        let at = self.pointer(address, u64::from(size));
        let ty = Type::Int(8 * size as u16);
        let value: Operand = self.b.value(self.block, Inst::Load { ty: ty.clone(), ptr: at.into(), align: 1, volatile: false }, "m").into();
        let value = if size == 8 { value } else { self.cast(Cast::ZExt, ty, value, I64) };
        self.swap(size, value)
    }

    fn store(&mut self, size: u32, value: Operand, address: Operand) {
        let at = self.pointer(address, u64::from(size));
        let value = self.swap(size, value);
        let ty = Type::Int(8 * size as u16);
        let value = if size == 8 { value } else { self.cast(Cast::Trunc, I64, value, ty.clone()) };
        self.b.push(self.block, Inst::Store { ty, value, ptr: at.into(), align: 1, volatile: false }, "");
    }

    fn load_wide(&mut self, address: Operand) -> Operand {
        let at = self.pointer(address, 16);
        self.b.value(self.block, Inst::Load { ty: I128, ptr: at.into(), align: 1, volatile: false }, "m").into()
    }

    fn store_wide(&mut self, value: Operand, address: Operand) {
        let at = self.pointer(address, 16);
        self.b.push(self.block, Inst::Store { ty: I128, value, ptr: at.into(), align: 1, volatile: false }, "");
    }

    // endregion

    // region Floats

    fn f(&mut self, n: u32) -> Operand {
        self.get(F64, self.lay.f + 8 * u64::from(n))
    }

    fn f_bits(&mut self, n: u32) -> Operand {
        self.get(I64, self.lay.f + 8 * u64::from(n))
    }

    fn set_f(&mut self, n: u32, value: Operand) {
        self.put(F64, self.lay.f + 8 * u64::from(n), value);
    }

    fn set_f_bits(&mut self, n: u32, value: Operand) {
        self.put(I64, self.lay.f + 8 * u64::from(n), value);
    }

    fn bits_of(&mut self, value: Operand) -> Operand {
        self.cast(Cast::Bitcast, F64, value, I64)
    }

    fn of_bits(&mut self, bits: Operand) -> Operand {
        self.cast(Cast::Bitcast, I64, bits, F64)
    }

    fn fbin(&mut self, op: BinOp, a: Operand, b: Operand) -> Operand {
        self.bin_of(F64, op, a, b)
    }

    fn fcmp(&mut self, ty: Type, cond: FCond, a: Operand, b: Operand) -> Operand {
        self.b.value(self.block, Inst::FCmp { cond, ty, lhs: a, rhs: b }, "is").into()
    }

    fn negated(&mut self, value: Operand) -> Operand {
        let bits = self.bits_of(value);
        let bits = self.bin(BinOp::Xor, bits, int(1 << 63));
        self.of_bits(bits)
    }

    /// The result of a float operation: one that is no number is the first operand's that is no
    /// number, made quiet, or the processor's own.
    fn float(&mut self, result: Operand, operands: &[Operand]) -> Operand {
        let mut pick = int(NAN);
        for operand in operands.iter().rev() {
            let none = self.fcmp(F64, FCond::Uno, operand.clone(), operand.clone());
            let bits = self.bits_of(operand.clone());
            let quiet = self.bin(BinOp::Or, bits, int(QUIET));
            pick = self.select(none, quiet, pick);
        }
        let none = self.fcmp(F64, FCond::Uno, result.clone(), result.clone());
        let bits = self.bits_of(result);
        let bits = self.select(none, pick, bits);
        self.of_bits(bits)
    }

    /// A double rounded to the single nearest it, as a double.
    fn single(&mut self, value: Operand) -> Operand {
        let narrow = self.cast(Cast::FPTrunc, F64, value, F32);
        self.cast(Cast::FPExt, F32, narrow, F64)
    }

    /// A double as a whole number of `bits` bits, rounded as `mode` says (the two bits of the
    /// status register, or the instruction's own toward zero) and kept within them.
    fn whole(&mut self, value: Operand, mode: Option<Operand>, bits: u32) -> Operand {
        let round = |lift: &mut Self, name: &str| lift.intrinsic(name, F64, vec![(F64, value.clone())]);
        let rounded = match mode {
            None => round(self, "llvm.trunc.f64"),
            Some(mode) => {
                let (even, toward, up, down) = (
                    round(self, "llvm.nearbyint.f64"),
                    round(self, "llvm.trunc.f64"),
                    round(self, "llvm.ceil.f64"),
                    round(self, "llvm.floor.f64"),
                );
                let (zero, one, two) = (
                    self.cmp(ICond::Eq, mode.clone(), int(0)),
                    self.cmp(ICond::Eq, mode.clone(), int(1)),
                    self.cmp(ICond::Eq, mode, int(2)),
                );
                let rest = self.select_of(F64, two, up, down);
                let rest = self.select_of(F64, one, toward, rest);
                self.select_of(F64, zero, even, rest)
            }
        };
        let (low, high, least, most) = if bits == 32 {
            (f64::from(i32::MIN), f64::from(i32::MAX), i64::from(i32::MIN), i64::from(i32::MAX))
        } else {
            (i64::MIN as f64, i64::MAX as f64, i64::MIN, i64::MAX)
        };
        let none = self.fcmp(F64, FCond::Uno, value.clone(), value);
        let under = self.fcmp(F64, FCond::Ole, rounded.clone(), Operand::Float(low));
        let over = self.fcmp(F64, FCond::Oge, rounded.clone(), Operand::Float(high));
        let outside = self.any(under.clone(), over.clone());
        let outside = self.any(outside, none.clone());
        let inside = self.select_of(F64, outside, Operand::Float(0.0), rounded);
        let whole = self.cast(Cast::FPToSI, F64, inside, I64);
        let whole = self.select(over, signed(most), whole);
        let whole = self.select(under, signed(least), whole);
        self.select(none, signed(least), whole)
    }

    // endregion

    // region Vectors

    fn v_place(&self, n: u32) -> u64 {
        self.lay.v + 16 * u64::from(n)
    }

    /// A vector register as one number, its first byte the lowest.
    fn v(&mut self, n: u32) -> Operand {
        let at = self.v_place(n);
        self.get(I128, at)
    }

    fn set_v(&mut self, n: u32, value: Operand) {
        let at = self.v_place(n);
        self.put(I128, at, value);
    }

    /// The elements of a vector register, each `size` bytes, as doublewords without their sign.
    fn elements(&mut self, n: u32, size: u32) -> Vec<Operand> {
        let at = self.v_place(n);
        (0..16 / size)
            .map(|k| {
                let value = self.narrow(8 * size as u16, at + u64::from(k * size));
                self.swap(size, value)
            })
            .collect()
    }

    /// The elements with their sign.
    fn signed_elements(&mut self, n: u32, size: u32) -> Vec<Operand> {
        let all = self.elements(n, size);
        all.into_iter().map(|value| self.sign(value, 8 * size)).collect()
    }

    fn set_elements(&mut self, n: u32, size: u32, values: Vec<Operand>) {
        let at = self.v_place(n);
        for (k, value) in values.into_iter().enumerate() {
            let value = self.swap(size, value);
            self.put_narrow(8 * size as u16, at + k as u64 * u64::from(size), value);
        }
    }

    /// The floats of a vector register.
    fn floats(&mut self, n: u32) -> Vec<Operand> {
        let words = self.elements(n, 4);
        words
            .into_iter()
            .map(|word| {
                let word = self.cast(Cast::Trunc, I64, word, I32);
                self.cast(Cast::Bitcast, I32, word, F32)
            })
            .collect()
    }

    fn float_word(&mut self, value: Operand) -> Operand {
        let word = self.cast(Cast::Bitcast, F32, value, I32);
        self.cast(Cast::ZExt, I32, word, I64)
    }

    /// A result of the vector unit's floats, as a word: if an operand is no number it is the
    /// first such, made quiet, and what the unit makes of nothing is its own.
    fn vector_float(&mut self, result: Operand, operands: &[Operand]) -> Operand {
        let none = self.fcmp(F32, FCond::Uno, result.clone(), result.clone());
        let bits = self.float_word(result);
        let mut pick = self.select(none, int(0x7fc0_0000), bits);
        for operand in operands.iter().rev() {
            let none = self.fcmp(F32, FCond::Uno, operand.clone(), operand.clone());
            let bits = self.float_word(operand.clone());
            let quiet = self.bin(BinOp::Or, bits, int(0x0040_0000));
            pick = self.select(none, quiet, pick);
        }
        pick
    }

    /// A value kept within two limits, which says so when it was outside them.
    fn keep(&mut self, value: Operand, low: i64, high: i64) -> Operand {
        let raised = self.intrinsic("llvm.smax.i64", I64, vec![(I64, value.clone()), (I64, signed(low))]);
        let kept = self.intrinsic("llvm.smin.i64", I64, vec![(I64, raised), (I64, signed(high))]);
        let outside = self.cmp(ICond::Ne, kept.clone(), value);
        self.over = Some(match self.over.take() {
            Some(over) => self.any(over, outside),
            None => outside,
        });
        kept
    }

    /// Thirty-two bytes of the function's own, made once where it starts.
    fn scratch(&mut self) -> ValueId {
        if let Some(scratch) = self.scratch {
            return scratch;
        }
        let scratch = self.b.value(self.entry, Inst::Alloca { ty: Type::array(32, I8), align: 16 }, "scratch");
        self.scratch = Some(scratch);
        scratch
    }

    // endregion

    /// Whether a conditional branch is taken, the counter counted down if it says to: `None`
    /// where it always is.
    fn taken(&mut self, w: u32, counts: bool) -> Option<Operand> {
        let (bo, bi) = (w >> 21 & 31, w >> 16 & 31);
        let mut taken = None;
        if counts && bo & 4 == 0 {
            let ctr = self.get(I64, self.lay.ctr);
            let ctr = self.bin(BinOp::Sub, ctr, int(1));
            self.put(I64, self.lay.ctr, ctr.clone());
            taken = Some(self.cmp(if bo & 2 != 0 { ICond::Eq } else { ICond::Ne }, ctr, int(0)));
        }
        if bo & 16 == 0 {
            let cr = self.cr();
            let bit = self.bin(BinOp::And, cr, int(u64::from(0x8000_0000u32 >> bi)));
            let held = self.cmp(if bo & 8 != 0 { ICond::Ne } else { ICond::Eq }, bit, int(0));
            taken = Some(match taken {
                Some(counted) => self.both(counted, held),
                None => held,
            });
        }
        taken
    }

    /// The condition of a trap instruction.
    fn trap(&mut self, to: u32, a: Operand, b: Operand) -> Operand {
        let mut is: Operand = Operand::FALSE;
        for (bit, cond) in [(16, ICond::Slt), (8, ICond::Sgt), (4, ICond::Eq), (2, ICond::Ult), (1, ICond::Ugt)] {
            if to & bit != 0 {
                let one = self.cmp(cond, a.clone(), b.clone());
                is = self.any(is, one);
            }
        }
        is
    }

    /// `a + b + carry`: the sum, and whether it carried out of the doubleword.
    fn sum(&mut self, a: Operand, b: Operand, carry: Operand) -> (Operand, Operand) {
        let first = self.bin(BinOp::Add, a.clone(), b);
        let one = self.cmp(ICond::Ult, first.clone(), a);
        let second = self.bin(BinOp::Add, first.clone(), carry);
        let two = self.cmp(ICond::Ult, second.clone(), first);
        let carried = self.any(one, two);
        (second, carried)
    }

    /// An instruction that is no transfer of control. It says no, having changed nothing, of one
    /// this lift has not.
    #[allow(clippy::too_many_lines)]
    fn simple(&mut self, w: u32) -> bool {
        let (d, a, b) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31);
        let simm = i64::from(w as i16);
        let uimm = u64::from(w & 0xffff);
        let rc = w & 1 != 0;
        match w >> 26 {
            2 | 3 => {
                let x = self.r(a);
                let x = if w >> 26 == 3 { self.sign(x, 32) } else { x };
                let is = self.trap(d, x, signed(simm));
                let not = self.bin_of(I1, BinOp::Xor, is, Operand::TRUE);
                self.only(not);
            }
            4 => return self.vector(w),
            7 => {
                let x = self.r(a);
                let value = self.bin(BinOp::Mul, x, signed(simm));
                self.set_r(d, value);
            }
            8 => {
                let x = self.r(a);
                let x = self.not(x);
                let (value, carried) = self.sum(x, signed(simm), int(1));
                self.set_r(d, value);
                self.set_flag(self.lay.ca, carried);
            }
            10 | 11 => {
                let is_signed = w >> 26 == 11;
                let mut x = self.r(a);
                let wide = w >> 21 & 1 != 0;
                let with = match (is_signed, wide) {
                    (true, _) => signed(simm),
                    (false, true) => int(uimm),
                    (false, false) => int(uimm),
                };
                if !wide {
                    x = if is_signed { self.sign(x, 32) } else { self.low(x, 32) };
                }
                self.compare(w >> 23 & 7, is_signed, x, with);
            }
            12 | 13 => {
                let x = self.r(a);
                let (value, carried) = self.sum(x, signed(simm), int(0));
                self.set_r(d, value.clone());
                self.set_flag(self.lay.ca, carried);
                if w >> 26 == 13 {
                    self.record(value);
                }
            }
            14 | 15 => {
                let base = self.base(a);
                let value = self.bin(BinOp::Add, base, signed(if w >> 26 == 14 { simm } else { simm << 16 }));
                self.set_r(d, value);
            }
            19 => return self.condition(w),
            20 | 21 | 23 => {
                let source = self.r(d);
                let amount = if w >> 26 == 23 {
                    let y = self.r(b);
                    self.bin(BinOp::And, y, int(31))
                } else {
                    int(u64::from(b))
                };
                let turned = self.rotate(32, source, amount);
                let high = self.bin(BinOp::Shl, turned.clone(), int(32));
                let turned = self.bin(BinOp::Or, turned, high);
                let keep = mask((w >> 6 & 31) + 32, (w >> 1 & 31) + 32);
                let mut value = self.bin(BinOp::And, turned, int(keep));
                if w >> 26 == 20 {
                    let target = self.r(a);
                    let rest = self.bin(BinOp::And, target, int(!keep));
                    value = self.bin(BinOp::Or, value, rest);
                }
                self.set_r(a, value.clone());
                if rc {
                    self.record(value);
                }
            }
            24..=29 => {
                let source = self.r(d);
                let with = int(if w >> 26 & 1 == 0 { uimm } else { uimm << 16 });
                let op = [BinOp::Or, BinOp::Or, BinOp::Xor, BinOp::Xor, BinOp::And, BinOp::And][(w >> 26) as usize - 24];
                let value = self.bin(op, source, with);
                self.set_r(a, value.clone());
                if w >> 26 >= 28 {
                    self.record(value);
                }
            }
            30 => {
                let source = self.r(d);
                let by_register = w >> 4 & 1 != 0;
                let fixed = b | (w >> 1 & 1) << 5;
                let amount = if by_register {
                    let y = self.r(b);
                    self.bin(BinOp::And, y, int(63))
                } else {
                    int(u64::from(fixed))
                };
                let edge = w >> 6 & 31 | w & 0x20;
                let turned = self.rotate(64, source, amount);
                let value = match if by_register { 8 + (w >> 1 & 1) } else { w >> 2 & 3 } {
                    0 | 8 => self.bin(BinOp::And, turned, int(mask(edge, 63))),
                    1 | 9 => self.bin(BinOp::And, turned, int(mask(0, edge))),
                    2 => self.bin(BinOp::And, turned, int(mask(edge, 63 - fixed))),
                    _ => {
                        let keep = mask(edge, 63 - fixed);
                        let target = self.r(a);
                        let (taken, rest) = (self.bin(BinOp::And, turned, int(keep)), self.bin(BinOp::And, target, int(!keep)));
                        self.bin(BinOp::Or, taken, rest)
                    }
                };
                self.set_r(a, value.clone());
                if rc {
                    self.record(value);
                }
            }
            31 => return self.extended(w),
            32..=45 => {
                let kind = w >> 26;
                let update = kind & 1 != 0;
                let base = if update { self.r(a) } else { self.base(a) };
                let at = self.bin(BinOp::Add, base, signed(simm));
                match kind {
                    32 | 33 => {
                        let value = self.load(4, at.clone());
                        self.set_r(d, value);
                    }
                    34 | 35 => {
                        let value = self.load(1, at.clone());
                        self.set_r(d, value);
                    }
                    40 | 41 => {
                        let value = self.load(2, at.clone());
                        self.set_r(d, value);
                    }
                    42 | 43 => {
                        let value = self.load(2, at.clone());
                        let value = self.sign(value, 16);
                        self.set_r(d, value);
                    }
                    _ => {
                        let value = self.r(d);
                        let size = match kind {
                            36 | 37 => 4,
                            38 | 39 => 1,
                            _ => 2,
                        };
                        self.store(size, value, at.clone());
                    }
                }
                if update {
                    self.set_r(a, at);
                }
            }
            46 | 47 => {
                // The registers from one on to the last, a word each: every word's place is
                // looked at before any is moved, so the interpreter is left the whole of it.
                let base = self.base(a);
                let at = self.bin(BinOp::Add, base, signed(simm));
                let places: Vec<(u32, Operand)> = (d..32)
                    .map(|n| {
                        let place = self.bin(BinOp::Add, at.clone(), int(u64::from(4 * (n - d))));
                        (n, place)
                    })
                    .collect();
                if w >> 26 == 46 {
                    let values: Vec<(u32, Operand)> = places.into_iter().map(|(n, place)| (n, self.load(4, place))).collect();
                    for (n, value) in values {
                        self.set_r(n, value);
                    }
                } else {
                    let pointers: Vec<(u32, ValueId)> = places.into_iter().map(|(n, place)| (n, self.pointer(place, 4))).collect();
                    for (n, pointer) in pointers {
                        let value = self.r(n);
                        let value = self.swap(4, value);
                        let value = self.cast(Cast::Trunc, I64, value, I32);
                        self.b.push(self.block, Inst::Store { ty: I32, value, ptr: pointer.into(), align: 1, volatile: false }, "");
                    }
                }
            }
            48..=55 => {
                let kind = w >> 26;
                let update = kind & 1 != 0;
                let base = if update { self.r(a) } else { self.base(a) };
                let at = self.bin(BinOp::Add, base, signed(simm));
                self.float_access(kind & 2 == 0, kind & 4 != 0, d, at.clone());
                if update {
                    self.set_r(a, at);
                }
            }
            58 => {
                let update = w & 3 == 1;
                if w & 3 == 3 {
                    return false;
                }
                let base = if update { self.r(a) } else { self.base(a) };
                let at = self.bin(BinOp::Add, base, signed(simm & !3));
                let value = if w & 3 == 2 {
                    let value = self.load(4, at.clone());
                    self.sign(value, 32)
                } else {
                    self.load(8, at.clone())
                };
                self.set_r(d, value);
                if update {
                    self.set_r(a, at);
                }
            }
            59 | 63 => return self.floating(w),
            62 => {
                let update = w & 3 == 1;
                if w & 2 != 0 {
                    return false;
                }
                let base = if update { self.r(a) } else { self.base(a) };
                let at = self.bin(BinOp::Add, base, signed(simm & !3));
                let value = self.r(d);
                self.store(8, value, at.clone());
                if update {
                    self.set_r(a, at);
                }
            }
            _ => return false,
        }
        true
    }

    /// A float register loaded or stored, a single or a double.
    fn float_access(&mut self, single: bool, is_store: bool, d: u32, at: Operand) {
        match (is_store, single) {
            (false, true) => {
                let word = self.load(4, at);
                let word = self.cast(Cast::Trunc, I64, word, I32);
                let value = self.cast(Cast::Bitcast, I32, word, F32);
                let value = self.cast(Cast::FPExt, F32, value, F64);
                self.set_f(d, value);
            }
            (false, false) => {
                let bits = self.load(8, at);
                self.set_f_bits(d, bits);
            }
            (true, true) => {
                let value = self.f(d);
                let value = self.cast(Cast::FPTrunc, F64, value, F32);
                let word = self.float_word(value);
                self.store(4, word, at);
            }
            (true, false) => {
                let bits = self.f_bits(d);
                self.store(8, bits, at);
            }
        }
    }

    /// The instructions of the condition register's own group.
    fn condition(&mut self, w: u32) -> bool {
        let (d, a, b) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31);
        let code = w >> 1 & 0x3ff;
        match code {
            0 => {
                let cr = self.cr();
                let value = self.bin(BinOp::LShr, cr, int(u64::from(28 - 4 * (w >> 18 & 7))));
                let value = self.bin(BinOp::And, value, int(0xf));
                self.field(w >> 23 & 7, value);
            }
            150 => {}
            33 | 129 | 193 | 225 | 257 | 289 | 417 | 449 => {
                let cr = self.cr();
                let (x, y) =
                    (self.bin(BinOp::LShr, cr.clone(), int(u64::from(31 - a))), self.bin(BinOp::LShr, cr.clone(), int(u64::from(31 - b))));
                let value = match code {
                    33 => {
                        let either = self.bin(BinOp::Or, x, y);
                        self.not(either)
                    }
                    129 => {
                        let y = self.not(y);
                        self.bin(BinOp::And, x, y)
                    }
                    193 => self.bin(BinOp::Xor, x, y),
                    225 => {
                        let both = self.bin(BinOp::And, x, y);
                        self.not(both)
                    }
                    257 => self.bin(BinOp::And, x, y),
                    289 => {
                        let differ = self.bin(BinOp::Xor, x, y);
                        self.not(differ)
                    }
                    417 => {
                        let y = self.not(y);
                        self.bin(BinOp::Or, x, y)
                    }
                    _ => self.bin(BinOp::Or, x, y),
                };
                let value = self.bin(BinOp::And, value, int(1));
                let placed = self.bin(BinOp::Shl, value, int(u64::from(31 - d)));
                let kept = self.bin(BinOp::And, cr, int(u64::from(!(1u32 << (31 - d)))));
                let cr = self.bin(BinOp::Or, kept, placed);
                self.set_cr(cr);
            }
            _ => return false,
        }
        true
    }

    /// The instructions of primary opcode 31.
    #[allow(clippy::too_many_lines)]
    fn extended(&mut self, w: u32) -> bool {
        let (d, a, b) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31);
        let rc = w & 1 != 0;
        let (x, y) = (self.r(a), self.r(b));
        // The arithmetic that may record an overflow, by its nine bits.
        let arithmetic = self.arithmetic(w, x.clone(), y.clone());
        if let Some(value) = arithmetic {
            self.set_r(d, value.clone());
            if rc {
                self.record(value);
            }
            return true;
        }
        self.rest(w, x, y)
    }

    /// The arithmetic of primary opcode 31 that may record an overflow: its result.
    #[allow(clippy::too_many_lines)]
    fn arithmetic(&mut self, w: u32, x: Operand, y: Operand) -> Option<Operand> {
        let code = w >> 1 & 0x3ff;
        let oe = w >> 10 & 1 != 0;
        match code & 0x1ff {
            8 | 10 | 40 | 136 | 138 | 200 | 202 | 232 | 234 | 266 | 104 => {
                let inverse = self.not(x.clone());
                let ca = |lift: &mut Self| lift.flag(lift.lay.ca);
                let (first, second, carry) = match code & 0x1ff {
                    8 | 40 => (inverse, y.clone(), int(1)),
                    10 | 266 => (x.clone(), y.clone(), int(0)),
                    136 => (inverse, y.clone(), ca(self)),
                    138 => (x.clone(), y.clone(), ca(self)),
                    200 => (inverse, int(0), ca(self)),
                    202 => (x.clone(), int(0), ca(self)),
                    232 => (inverse, signed(-1), ca(self)),
                    234 => (x.clone(), signed(-1), ca(self)),
                    _ => (inverse, int(0), int(1)),
                };
                let (value, carried) = self.sum(first.clone(), second.clone(), carry);
                if !matches!(code & 0x1ff, 40 | 266 | 104) {
                    self.set_flag(self.lay.ca, carried);
                }
                if oe {
                    let (p, q) = (self.bin(BinOp::Xor, first, value.clone()), self.bin(BinOp::Xor, second, value.clone()));
                    let both = self.bin(BinOp::And, p, q);
                    let yes = self.cmp(ICond::Slt, both, int(0));
                    self.overflow(yes);
                }
                Some(value)
            }
            233 => {
                let value = self.bin(BinOp::Mul, x.clone(), y.clone());
                if oe {
                    let (p, q) = (self.cast(Cast::SExt, I64, x, I128), self.cast(Cast::SExt, I64, y, I128));
                    let wide = self.bin_of(I128, BinOp::Mul, p, q);
                    let back = self.cast(Cast::SExt, I64, value.clone(), I128);
                    let yes: Operand = self.b.icmp(self.block, ICond::Ne, I128, wide, back, "is").into();
                    self.overflow(yes);
                }
                Some(value)
            }
            235 => {
                let (p, q) = (self.sign(x, 32), self.sign(y, 32));
                let value = self.bin(BinOp::Mul, p, q);
                if oe {
                    let back = self.sign(value.clone(), 32);
                    let yes = self.cmp(ICond::Ne, value.clone(), back);
                    self.overflow(yes);
                }
                Some(value)
            }
            457 | 489 | 459 | 491 => {
                let is_signed = matches!(code & 0x1ff, 489 | 491);
                let word = matches!(code & 0x1ff, 459 | 491);
                let (p, q) = match (word, is_signed) {
                    (true, true) => (self.sign(x, 32), self.sign(y, 32)),
                    (true, false) => (self.low(x, 32), self.low(y, 32)),
                    _ => (x, y),
                };
                let mut none = self.cmp(ICond::Eq, q.clone(), int(0));
                if is_signed {
                    let least = if word { i64::from(i32::MIN) } else { i64::MIN };
                    let (least, minus) = (self.cmp(ICond::Eq, p.clone(), signed(least)), self.cmp(ICond::Eq, q.clone(), signed(-1)));
                    let past = self.both(least, minus);
                    none = self.any(none, past);
                }
                let by = self.select(none.clone(), int(1), q);
                let quotient = self.bin(if is_signed { BinOp::SDiv } else { BinOp::UDiv }, p, by);
                let quotient = if word { self.low(quotient, 32) } else { quotient };
                let value = self.select(none.clone(), int(0), quotient);
                if oe {
                    self.overflow(none);
                }
                Some(value)
            }
            9 | 11 | 73 | 75 if code < 0x200 => Some(match code {
                9 | 73 => {
                    let wider = if code == 9 { Cast::ZExt } else { Cast::SExt };
                    let (p, q) = (self.cast(wider, I64, x, I128), self.cast(wider, I64, y, I128));
                    let wide = self.bin_of(I128, BinOp::Mul, p, q);
                    let high = self.bin_of(I128, BinOp::LShr, wide, Operand::Int(64));
                    self.cast(Cast::Trunc, I128, high, I64)
                }
                11 => {
                    let (p, q) = (self.low(x, 32), self.low(y, 32));
                    let product = self.bin(BinOp::Mul, p, q);
                    self.bin(BinOp::LShr, product, int(32))
                }
                _ => {
                    let (p, q) = (self.sign(x, 32), self.sign(y, 32));
                    let product = self.bin(BinOp::Mul, p, q);
                    self.bin(BinOp::AShr, product, int(32))
                }
            }),
            _ => None,
        }
    }

    /// The rest of primary opcode 31: the compares, the special registers, the logic and the
    /// shifts, and the loads and stores by two registers.
    #[allow(clippy::too_many_lines)]
    fn rest(&mut self, w: u32, x: Operand, y: Operand) -> bool {
        let (d, a, b) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31);
        let rc = w & 1 != 0;
        let code = w >> 1 & 0x3ff;
        let s = self.r(d);
        let base = self.base(a);
        let at = self.bin(BinOp::Add, base, y.clone());
        match code {
            0 | 32 => {
                let is_signed = code == 0;
                let (p, q) = match (w >> 21 & 1 != 0, is_signed) {
                    (true, _) => (x, y),
                    (false, true) => (self.sign(x, 32), self.sign(y, 32)),
                    (false, false) => (self.low(x, 32), self.low(y, 32)),
                };
                self.compare(w >> 23 & 7, is_signed, p, q);
            }
            4 | 68 => {
                let (p, q) = if code == 4 { (self.sign(x, 32), self.sign(y, 32)) } else { (x, y) };
                let is = self.trap(d, p, q);
                let not = self.bin_of(I1, BinOp::Xor, is, Operand::TRUE);
                self.only(not);
            }
            19 => {
                let cr = self.cr();
                self.set_r(d, cr);
            }
            144 => {
                let fields = w >> 12 & 0xff;
                let keep = (0..8).filter(|n| fields >> (7 - n) & 1 != 0).fold(0u32, |keep, n| keep | 0xf000_0000 >> (4 * n));
                let cr = self.cr();
                let (taken, kept) = (self.bin(BinOp::And, s, int(u64::from(keep))), self.bin(BinOp::And, cr, int(u64::from(!keep))));
                let cr = self.bin(BinOp::Or, taken, kept);
                self.set_cr(cr);
            }
            512 => {
                let (so, ov, ca) = (self.flag(self.lay.so), self.flag(self.lay.ov), self.flag(self.lay.ca));
                let (so, ov, ca) = (self.bin(BinOp::Shl, so, int(3)), self.bin(BinOp::Shl, ov, int(2)), self.bin(BinOp::Shl, ca, int(1)));
                let bits = self.bin(BinOp::Or, so, ov);
                let bits = self.bin(BinOp::Or, bits, ca);
                self.field(w >> 23 & 7, bits);
                for flag in [self.lay.so, self.lay.ov, self.lay.ca] {
                    self.put(I8, flag, int(0));
                }
            }
            339 | 371 => {
                let value = match a | b << 5 {
                    1 => {
                        let (so, ov, ca) = (self.flag(self.lay.so), self.flag(self.lay.ov), self.flag(self.lay.ca));
                        let (so, ov, ca) =
                            (self.bin(BinOp::Shl, so, int(31)), self.bin(BinOp::Shl, ov, int(30)), self.bin(BinOp::Shl, ca, int(29)));
                        let count = self.flag(self.lay.count);
                        let count = self.bin(BinOp::And, count, int(0x7f));
                        let bits = self.bin(BinOp::Or, so, ov);
                        let bits = self.bin(BinOp::Or, bits, ca);
                        self.bin(BinOp::Or, bits, count)
                    }
                    8 => self.get(I64, self.lay.lr),
                    9 => self.get(I64, self.lay.ctr),
                    256 => self.narrow(32, self.lay.vrsave),
                    268 => self.get(I64, self.lay.time),
                    269 => {
                        let time = self.get(I64, self.lay.time);
                        self.bin(BinOp::LShr, time, int(32))
                    }
                    _ => return false,
                };
                self.set_r(d, value);
            }
            467 => match a | b << 5 {
                1 => {
                    for (flag, bit) in [(self.lay.so, 31), (self.lay.ov, 30), (self.lay.ca, 29)] {
                        let value = self.bin(BinOp::LShr, s.clone(), int(bit));
                        let value = self.bin(BinOp::And, value, int(1));
                        self.put_narrow(8, flag, value);
                    }
                    let count = self.bin(BinOp::And, s, int(0x7f));
                    self.put_narrow(8, self.lay.count, count);
                }
                8 => self.put(I64, self.lay.lr, s),
                9 => self.put(I64, self.lay.ctr, s),
                256 => self.put_narrow(32, self.lay.vrsave, s),
                _ => return false,
            },
            28 | 60 | 124 | 284 | 316 | 412 | 444 | 476 | 26 | 58 | 922 | 954 | 986 | 24 | 27 | 536 | 539 | 792 | 794 | 824 | 826 | 827 => {
                let value = match code {
                    28 => self.bin(BinOp::And, s, y),
                    60 => {
                        let y = self.not(y);
                        self.bin(BinOp::And, s, y)
                    }
                    124 => {
                        let either = self.bin(BinOp::Or, s, y);
                        self.not(either)
                    }
                    284 => {
                        let differ = self.bin(BinOp::Xor, s, y);
                        self.not(differ)
                    }
                    316 => self.bin(BinOp::Xor, s, y),
                    412 => {
                        let y = self.not(y);
                        self.bin(BinOp::Or, s, y)
                    }
                    444 => self.bin(BinOp::Or, s, y),
                    476 => {
                        let both = self.bin(BinOp::And, s, y);
                        self.not(both)
                    }
                    26 => {
                        let word = self.cast(Cast::Trunc, I64, s, I32);
                        let count = self.intrinsic("llvm.ctlz.i32", I32, vec![(I32, word), (I1, Operand::FALSE)]);
                        self.cast(Cast::ZExt, I32, count, I64)
                    }
                    58 => self.intrinsic("llvm.ctlz.i64", I64, vec![(I64, s), (I1, Operand::FALSE)]),
                    922 => self.sign(s, 16),
                    954 => self.sign(s, 8),
                    986 => self.sign(s, 32),
                    24 | 536 | 27 | 539 => {
                        let word = matches!(code, 24 | 536);
                        let (past, within) = if word { (0x20, 31) } else { (0x40, 63) };
                        let gone = self.bin(BinOp::And, y.clone(), int(past));
                        let gone = self.cmp(ICond::Ne, gone, int(0));
                        let amount = self.bin(BinOp::And, y, int(within));
                        let value = if word { self.low(s, 32) } else { s };
                        let moved = self.bin(if matches!(code, 24 | 27) { BinOp::Shl } else { BinOp::LShr }, value, amount);
                        let moved = if word { self.low(moved, 32) } else { moved };
                        self.select(gone, int(0), moved)
                    }
                    _ => {
                        // The shifts right with the sign, which carry when a negative number
                        // loses bits that were set.
                        let word = matches!(code, 792 | 824);
                        let (bits, most) = if word { (32, 31u64) } else { (64, 63) };
                        let amount = match code {
                            824 => int(u64::from(b)),
                            792 => self.bin(BinOp::And, y, int(0x3f)),
                            794 => self.bin(BinOp::And, y, int(0x7f)),
                            _ => int(u64::from(b | (w >> 1 & 1) << 5)),
                        };
                        let value = self.sign(s, bits);
                        let far = self.cmp(ICond::Ugt, amount.clone(), int(most));
                        let by = self.select(far.clone(), int(most), amount.clone());
                        let moved = self.bin(BinOp::AShr, value.clone(), by.clone());
                        let lost = self.bin(BinOp::Shl, signed(-1), by);
                        let lost = self.not(lost);
                        let lost = self.bin(BinOp::And, value.clone(), lost);
                        let lost = if word { self.low(lost, 32) } else { lost };
                        let lost = self.cmp(ICond::Ne, lost, int(0));
                        let negative = self.cmp(ICond::Slt, value, int(0));
                        let lost = self.any(far, lost);
                        let carried = self.both(negative, lost);
                        self.set_flag(self.lay.ca, carried);
                        moved
                    }
                };
                self.set_r(a, value.clone());
                if rc {
                    self.record(value);
                }
            }
            23 | 55 | 21 | 53 | 87 | 119 | 279 | 311 | 343 | 375 | 341 | 373 | 534 | 790 => {
                let (size, extends, turned) = match code {
                    23 | 55 => (4, false, false),
                    21 | 53 => (8, false, false),
                    87 | 119 => (1, false, false),
                    279 | 311 => (2, false, false),
                    343 | 375 => (2, true, false),
                    341 | 373 => (4, true, false),
                    534 => (4, false, true),
                    _ => (2, false, true),
                };
                let mut value = self.load(size, at.clone());
                if extends {
                    value = self.sign(value, 8 * size);
                }
                if turned {
                    value = self.swap(size, value);
                }
                self.set_r(d, value);
            }
            151 | 183 | 149 | 181 | 215 | 247 | 407 | 439 | 662 | 918 => {
                let (size, turned) = match code {
                    151 | 183 => (4, false),
                    149 | 181 => (8, false),
                    215 | 247 => (1, false),
                    407 | 439 => (2, false),
                    662 => (4, true),
                    _ => (2, true),
                };
                let value = if turned { self.swap(size, s) } else { s };
                self.store(size, value, at.clone());
            }
            535 | 567 => self.float_access(true, false, d, at.clone()),
            599 | 631 => self.float_access(false, false, d, at.clone()),
            663 | 695 => self.float_access(true, true, d, at.clone()),
            727 | 759 => self.float_access(false, true, d, at.clone()),
            983 => {
                let bits = self.f_bits(d);
                self.store(4, bits, at.clone());
            }
            20 | 84 => {
                let value = self.load(if code == 20 { 4 } else { 8 }, at.clone());
                self.put(I8, self.lay.reserved, int(1));
                self.put_narrow(32, self.lay.reserved_at, at.clone());
                self.put(I64, self.lay.reserved_value, value.clone());
                self.set_r(d, value);
            }
            150 | 214 => {
                // The store happens if what is there is still what was read: what is there is
                // stored again where it does not.
                let size = if code == 150 { 4 } else { 8 };
                let pointer = self.pointer(at.clone(), u64::from(size));
                let ty = Type::Int(8 * size as u16);
                let raw: Operand =
                    self.b.value(self.block, Inst::Load { ty: ty.clone(), ptr: pointer.into(), align: 1, volatile: false }, "m").into();
                let now = if size == 8 { raw.clone() } else { self.cast(Cast::ZExt, ty.clone(), raw.clone(), I64) };
                let now = self.swap(size, now);
                let (reserved, place, value) =
                    (self.flag(self.lay.reserved), self.narrow(32, self.lay.reserved_at), self.get(I64, self.lay.reserved_value));
                let address = self.low(at.clone(), 32);
                let (held, here, same) =
                    (self.cmp(ICond::Ne, reserved, int(0)), self.cmp(ICond::Eq, place, address), self.cmp(ICond::Eq, value, now));
                let held = self.both(held, here);
                let held = self.both(held, same);
                self.put(I8, self.lay.reserved, int(0));
                let new = self.swap(size, s);
                let new = if size == 8 { new } else { self.cast(Cast::Trunc, I64, new, ty.clone()) };
                let stored = self.select_of(ty.clone(), held.clone(), new, raw);
                self.b.push(self.block, Inst::Store { ty, value: stored, ptr: pointer.into(), align: 1, volatile: false }, "");
                let held = self.bit(held);
                let held = self.bin(BinOp::Shl, held, int(1));
                let so = self.flag(self.lay.so);
                let bits = self.bin(BinOp::Or, held, so);
                self.field(0, bits);
            }
            1014 => {
                // A line of the cache cleared: a hundred and twenty-eight bytes, in one page.
                let line = self.bin(BinOp::And, at.clone(), int(0xffff_ff80));
                let pointer = self.pointer(line, 128);
                for n in 0..8 {
                    let place = self.b.gep(self.block, I8, pointer, vec![(I64, int(16 * n))], "line");
                    self.b.push(self.block, Inst::Store { ty: I128, value: int(0), ptr: place.into(), align: 1, volatile: false }, "");
                }
            }
            54 | 86 | 246 | 278 | 470 | 598 | 854 | 982 | 342 | 374 | 822 => {}
            6 | 38 => {
                let turn = self.bin(BinOp::And, at.clone(), int(15));
                let first = if code == 6 { turn } else { self.bin(BinOp::Sub, int(16), turn) };
                let values = (0..16).map(|n| self.bin(BinOp::Add, first.clone(), int(n))).collect();
                self.set_elements(d, 1, values);
            }
            7 | 39 | 71 | 103 | 359 => {
                let place = self.bin(BinOp::And, at.clone(), signed(!15));
                let value = self.load_wide(place);
                self.set_v(d, value);
            }
            231 | 487 => {
                let place = self.bin(BinOp::And, at.clone(), signed(!15));
                let value = self.v(d);
                self.store_wide(value, place);
            }
            135 | 167 | 199 => {
                // One element of the register, the one the address's place in its sixteen names.
                let size = match code {
                    135 => 1u32,
                    167 => 2,
                    _ => 4,
                };
                let place = self.bin(BinOp::And, at.clone(), signed(-i64::from(size)));
                let within = self.bin(BinOp::And, at.clone(), int(u64::from(16 - size)));
                let from = self.lay.v + 16 * u64::from(d);
                let from = self.place(from);
                let from = self.b.gep(self.block, I8, from, vec![(I64, within)], "element");
                let ty = Type::Int(8 * size as u16);
                let raw: Operand =
                    self.b.value(self.block, Inst::Load { ty: ty.clone(), ptr: from.into(), align: 1, volatile: false }, "e").into();
                let pointer = self.pointer(place, u64::from(size));
                self.b.push(self.block, Inst::Store { ty, value: raw, ptr: pointer.into(), align: 1, volatile: false }, "");
            }
            519 | 775 | 551 | 807 | 647 | 903 | 679 | 935 => {
                // The part of a register on one side of an address within its sixteen bytes: the
                // sixteen are read whole, and what is not the part's is written back as it was.
                let left = matches!(code, 519 | 775 | 647 | 903);
                let stores = matches!(code, 647 | 903 | 679 | 935);
                let within = self.bin(BinOp::And, at.clone(), int(15));
                let none = self.cmp(ICond::Eq, within.clone(), int(0));
                if !left {
                    // Nothing is on the right of an address at the start of its sixteen.
                    let some = self.bin_of(I1, BinOp::Xor, none, Operand::TRUE);
                    self.only(some);
                }
                let place = self.bin(BinOp::And, at.clone(), signed(!15));
                let pointer = self.pointer(place, 16);
                let there: Operand =
                    self.b.value(self.block, Inst::Load { ty: I128, ptr: pointer.into(), align: 1, volatile: false }, "m").into();
                let bits = self.bin(BinOp::Shl, within, int(3));
                let bits = self.cast(Cast::ZExt, I64, bits, I128);
                let back = self.bin_of(I128, BinOp::Sub, Operand::Int(128), bits.clone());
                let value = match (stores, left) {
                    (false, true) => self.bin_of(I128, BinOp::LShr, there, bits),
                    (false, false) => self.bin_of(I128, BinOp::Shl, there, back),
                    (true, true) => {
                        let register = self.v(d);
                        let (moved, ones) =
                            (self.bin_of(I128, BinOp::Shl, register, bits.clone()), self.bin_of(I128, BinOp::Shl, Operand::Int(-1), bits));
                        let ones = self.bin_of(I128, BinOp::Xor, ones, Operand::Int(-1));
                        let kept = self.bin_of(I128, BinOp::And, there, ones);
                        self.bin_of(I128, BinOp::Or, moved, kept)
                    }
                    (true, false) => {
                        let register = self.v(d);
                        let (moved, ones) =
                            (self.bin_of(I128, BinOp::LShr, register, back), self.bin_of(I128, BinOp::Shl, Operand::Int(-1), bits));
                        let kept = self.bin_of(I128, BinOp::And, there, ones);
                        self.bin_of(I128, BinOp::Or, moved, kept)
                    }
                };
                if stores {
                    self.b.push(self.block, Inst::Store { ty: I128, value, ptr: pointer.into(), align: 1, volatile: false }, "");
                } else {
                    self.set_v(d, value);
                }
            }
            _ => return false,
        }
        if matches!(code, 55 | 53 | 119 | 311 | 375 | 373 | 183 | 181 | 247 | 439 | 567 | 631 | 695 | 759) {
            self.set_r(a, at);
        }
        true
    }

    /// The instructions of the float unit, of primary opcodes 59 (singles) and 63.
    #[allow(clippy::too_many_lines)]
    fn floating(&mut self, w: u32) -> bool {
        let (d, a, b, c) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31, w >> 6 & 31);
        let single = w >> 26 == 59;
        let fma =
            |lift: &mut Self, x: Operand, z: Operand, y: Operand| lift.intrinsic("llvm.fma.f64", F64, vec![(F64, x), (F64, z), (F64, y)]);
        let five = w >> 1 & 31;
        let arithmetic = match five {
            18 | 20 | 21 | 22 | 25 | 28..=31 => true,
            24 => single,
            26 | 23 => !single,
            _ => false,
        };
        if arithmetic {
            let (x, y, z) = (self.f(a), self.f(b), self.f(c));
            let value = match five {
                18 => {
                    let value = self.fbin(BinOp::FDiv, x.clone(), y.clone());
                    self.float(value, &[x, y])
                }
                20 => {
                    let value = self.fbin(BinOp::FSub, x.clone(), y.clone());
                    self.float(value, &[x, y])
                }
                21 => {
                    let value = self.fbin(BinOp::FAdd, x.clone(), y.clone());
                    self.float(value, &[x, y])
                }
                22 => {
                    let value = self.intrinsic("llvm.sqrt.f64", F64, vec![(F64, y.clone())]);
                    self.float(value, &[y])
                }
                24 => {
                    let value = self.fbin(BinOp::FDiv, Operand::Float(1.0), y.clone());
                    self.float(value, &[y])
                }
                25 => {
                    let value = self.fbin(BinOp::FMul, x.clone(), z.clone());
                    self.float(value, &[x, z])
                }
                26 => {
                    let root = self.intrinsic("llvm.sqrt.f64", F64, vec![(F64, y.clone())]);
                    let value = self.fbin(BinOp::FDiv, Operand::Float(1.0), root);
                    self.float(value, &[y])
                }
                23 => {
                    let is = self.fcmp(F64, FCond::Oge, x, Operand::Float(0.0));
                    self.select_of(F64, is, z, y)
                }
                _ => {
                    // A product and a sum rounded once; the subtracting forms take the third
                    // operand away, and the negating ones turn the sign of what comes.
                    let third = if five & 1 == 0 { self.negated(y.clone()) } else { y.clone() };
                    let mut value = fma(self, x.clone(), z.clone(), third);
                    if five >= 30 {
                        value = self.negated(value);
                    }
                    self.float(value, &[x, y, z])
                }
            };
            let value = if single { self.single(value) } else { value };
            self.set_f(d, value);
        } else if single {
            return false;
        } else {
            match w >> 1 & 0x3ff {
                0 | 32 => {
                    let (x, y) = (self.f(a), self.f(b));
                    let (none, less, greater) = (
                        self.fcmp(F64, FCond::Uno, x.clone(), y.clone()),
                        self.fcmp(F64, FCond::Olt, x.clone(), y.clone()),
                        self.fcmp(F64, FCond::Ogt, x, y),
                    );
                    let bits = self.select(greater, int(4), int(2));
                    let bits = self.select(less, int(8), bits);
                    let bits = self.select(none, int(1), bits);
                    self.field(w >> 23 & 7, bits.clone());
                    let fpscr = self.narrow(32, self.lay.fpscr);
                    let kept = self.bin(BinOp::And, fpscr, int(!0xf000 & 0xffff_ffff));
                    let placed = self.bin(BinOp::Shl, bits, int(12));
                    let fpscr = self.bin(BinOp::Or, kept, placed);
                    self.put_narrow(32, self.lay.fpscr, fpscr);
                }
                12 => {
                    let y = self.f(b);
                    let value = self.single(y);
                    self.set_f(d, value);
                }
                code @ (14 | 15 | 814 | 815) => {
                    let y = self.f(b);
                    let mode = if matches!(code, 14 | 814) {
                        let fpscr = self.narrow(32, self.lay.fpscr);
                        Some(self.bin(BinOp::And, fpscr, int(3)))
                    } else {
                        None
                    };
                    let bits = if code < 800 {
                        let whole = self.whole(y, mode, 32);
                        let whole = self.low(whole, 32);
                        self.bin(BinOp::Or, whole, int(0xfff8_0000_0000_0000))
                    } else {
                        self.whole(y, mode, 64)
                    };
                    self.set_f_bits(d, bits);
                }
                846 => {
                    let bits = self.f_bits(b);
                    let value = self.cast(Cast::SIToFP, I64, bits, F64);
                    self.set_f(d, value);
                }
                code @ (40 | 72 | 136 | 264) => {
                    let bits = self.f_bits(b);
                    let sign = int(1 << 63);
                    let bits = match code {
                        40 => self.bin(BinOp::Xor, bits, sign),
                        136 => self.bin(BinOp::Or, bits, sign),
                        264 => self.bin(BinOp::And, bits, int(i64::MAX as u64)),
                        _ => bits,
                    };
                    self.set_f_bits(d, bits);
                }
                583 => {
                    let fpscr = self.narrow(32, self.lay.fpscr);
                    self.set_f_bits(d, fpscr);
                }
                711 => {
                    let fields = w >> 17 & 0xff;
                    let keep = (0..8).filter(|n| fields >> (7 - n) & 1 != 0).fold(0u32, |keep, n| keep | 0xf000_0000 >> (4 * n));
                    let (from, fpscr) = (self.f_bits(b), self.narrow(32, self.lay.fpscr));
                    let (taken, kept) =
                        (self.bin(BinOp::And, from, int(u64::from(keep))), self.bin(BinOp::And, fpscr, int(u64::from(!keep))));
                    let fpscr = self.bin(BinOp::Or, taken, kept);
                    self.put_narrow(32, self.lay.fpscr, fpscr);
                }
                134 => {
                    let shift = 28 - 4 * (w >> 23 & 7);
                    let fpscr = self.narrow(32, self.lay.fpscr);
                    let kept = self.bin(BinOp::And, fpscr, int(u64::from(!(0xfu32 << shift))));
                    let fpscr = self.bin(BinOp::Or, kept, int(u64::from((w >> 12 & 0xf) << shift)));
                    self.put_narrow(32, self.lay.fpscr, fpscr);
                }
                code @ (38 | 70) => {
                    let fpscr = self.narrow(32, self.lay.fpscr);
                    let bit = 1u32 << (31 - d);
                    let fpscr = if code == 38 {
                        self.bin(BinOp::Or, fpscr, int(u64::from(bit)))
                    } else {
                        self.bin(BinOp::And, fpscr, int(u64::from(!bit)))
                    };
                    self.put_narrow(32, self.lay.fpscr, fpscr);
                }
                64 => {
                    let fpscr = self.narrow(32, self.lay.fpscr);
                    let value = self.bin(BinOp::LShr, fpscr, int(u64::from(28 - 4 * (w >> 18 & 7))));
                    let value = self.bin(BinOp::And, value, int(0xf));
                    self.field(w >> 23 & 7, value);
                }
                _ => return false,
            }
        }
        if w & 1 != 0 {
            let fpscr = self.narrow(32, self.lay.fpscr);
            let top = self.bin(BinOp::LShr, fpscr, int(28));
            self.field(1, top);
        }
        true
    }

    /// The instructions of the vector unit, of primary opcode 4.
    #[allow(clippy::too_many_lines)]
    fn vector(&mut self, w: u32) -> bool {
        let (d, a, b, c) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31, w >> 6 & 31);
        let immediate = w >> 16 & 31;
        let spread = i64::from(immediate as i32) << 59 >> 59;
        self.over = None;
        let (i8s, u8s) = ((-128, 127), (0, 255));
        let (i16s, u16s) = ((-0x8000, 0x7fff), (0, 0xffff));
        let (i32s, u32s) = ((i64::from(i32::MIN), i64::from(i32::MAX)), (0, i64::from(u32::MAX)));
        // The size of the elements of a group of four codes a byte, a halfword and a word apart.
        let sized = |code: u32, first: u32| -> Option<u32> {
            match code.checked_sub(first)? {
                0 => Some(1),
                64 => Some(2),
                128 => Some(4),
                _ => None,
            }
        };
        let limits = |size: u32, is_signed: bool| match (size, is_signed) {
            (1, true) => i8s,
            (1, false) => u8s,
            (2, true) => i16s,
            (2, false) => u16s,
            (_, true) => i32s,
            (_, false) => u32s,
        };
        let mut compared = None;
        match w & 0x3f {
            32 | 33 => {
                let (x, y, z) = (self.signed_elements(a, 2), self.signed_elements(b, 2), self.signed_elements(c, 2));
                let values = (0..8)
                    .map(|n| {
                        let mut product = self.bin(BinOp::Mul, x[n].clone(), y[n].clone());
                        if w & 0x3f == 33 {
                            product = self.bin(BinOp::Add, product, int(0x4000));
                        }
                        let high = self.bin(BinOp::AShr, product, int(15));
                        let all = self.bin(BinOp::Add, high, z[n].clone());
                        self.keep(all, i16s.0, i16s.1)
                    })
                    .collect();
                self.set_elements(d, 2, values);
            }
            34 => {
                let (x, y, z) = (self.elements(a, 2), self.elements(b, 2), self.elements(c, 2));
                let values = (0..8)
                    .map(|n| {
                        let product = self.bin(BinOp::Mul, x[n].clone(), y[n].clone());
                        self.bin(BinOp::Add, product, z[n].clone())
                    })
                    .collect();
                self.set_elements(d, 2, values);
            }
            code @ (36..=41) => {
                // The sums of products: of bytes four to a word, or of halfwords two to one,
                // added to the third register's word, some kept within a word's limits.
                let size = if code < 38 { 1 } else { 2 };
                let each = 4 / size as usize;
                let x = if matches!(code, 37 | 40 | 41) { self.signed_elements(a, size) } else { self.elements(a, size) };
                let y = if matches!(code, 40 | 41) { self.signed_elements(b, size) } else { self.elements(b, size) };
                let z = if code == 41 { self.signed_elements(c, 4) } else { self.elements(c, 4) };
                let values = (0..4)
                    .map(|n| {
                        let mut all = z[n].clone();
                        for k in 0..each {
                            let product = self.bin(BinOp::Mul, x[each * n + k].clone(), y[each * n + k].clone());
                            // The sums that wrap do so a product at a time, within a word.
                            let product = if matches!(code, 39 | 41) { product } else { self.low(product, 32) };
                            all = self.bin(BinOp::Add, all, product);
                        }
                        match code {
                            39 => self.keep(all, u32s.0, u32s.1),
                            41 => self.keep(all, i32s.0, i32s.1),
                            _ => all,
                        }
                    })
                    .collect();
                self.set_elements(d, 4, values);
            }
            42 => {
                let (x, y, z) = (self.v(a), self.v(b), self.v(c));
                let none = self.bin_of(I128, BinOp::Xor, z.clone(), Operand::Int(-1));
                let (first, second) = (self.bin_of(I128, BinOp::And, x, none), self.bin_of(I128, BinOp::And, y, z));
                let value = self.bin_of(I128, BinOp::Or, first, second);
                self.set_v(d, value);
            }
            43 => {
                let (x, y) = (self.v(a), self.v(b));
                let picks = self.elements(c, 1);
                let scratch = self.scratch();
                let second = self.b.gep(self.block, I8, scratch, vec![(I64, int(16))], "second");
                self.b.push(self.block, Inst::Store { ty: I128, value: x, ptr: scratch.into(), align: 1, volatile: false }, "");
                self.b.push(self.block, Inst::Store { ty: I128, value: y, ptr: second.into(), align: 1, volatile: false }, "");
                let values = picks
                    .into_iter()
                    .map(|pick| {
                        let from = self.bin(BinOp::And, pick, int(31));
                        let from = self.b.gep(self.block, I8, scratch, vec![(I64, from)], "from");
                        let byte: Operand =
                            self.b.value(self.block, Inst::Load { ty: I8, ptr: from.into(), align: 1, volatile: false }, "b").into();
                        self.cast(Cast::ZExt, I8, byte, I64)
                    })
                    .collect();
                self.set_elements(d, 1, values);
            }
            44 => {
                let (x, y) = (self.elements(a, 1), self.elements(b, 1));
                let by = (w >> 6 & 15) as usize;
                let values = (0..16).map(|n| if n + by < 16 { x[n + by].clone() } else { y[n + by - 16].clone() }).collect();
                self.set_elements(d, 1, values);
            }
            code @ (46 | 47) => {
                let (x, y, z) = (self.floats(a), self.floats(b), self.floats(c));
                let values = (0..4)
                    .map(|n| {
                        let negative = |lift: &mut Self, value: Operand| {
                            let bits = lift.cast(Cast::Bitcast, F32, value, I32);
                            let bits = lift.bin_of(I32, BinOp::Xor, bits, int(0x8000_0000));
                            lift.cast(Cast::Bitcast, I32, bits, F32)
                        };
                        let third = if code == 47 { negative(self, y[n].clone()) } else { y[n].clone() };
                        let mut value = self.intrinsic("llvm.fma.f32", F32, vec![(F32, x[n].clone()), (F32, z[n].clone()), (F32, third)]);
                        if code == 47 {
                            value = negative(self, value);
                        }
                        self.vector_float(value, &[x[n].clone(), y[n].clone(), z[n].clone()])
                    })
                    .collect();
                self.set_elements(d, 4, values);
            }
            35 | 45 => return false,
            _ => {
                let code = w & 0x7ff;
                // The groups of three sizes that work an element at a time on two registers.
                let group = [
                    (0u32, "add"),
                    (512, "addu"),
                    (768, "adds"),
                    (1024, "sub"),
                    (1536, "subu"),
                    (1792, "subs"),
                    (2, "maxu"),
                    (258, "maxs"),
                    (514, "minu"),
                    (770, "mins"),
                    (1026, "avgu"),
                    (1282, "avgs"),
                    (4, "rol"),
                    (260, "shl"),
                    (516, "shr"),
                    (772, "sar"),
                ]
                .into_iter()
                .find_map(|(first, what)| sized(code, first).map(|size| (what, size)));
                if let Some((what, size)) = group {
                    let bits = 8 * size;
                    let is_signed = matches!(what, "adds" | "subs" | "maxs" | "mins" | "avgs" | "sar");
                    let (x, y) = if is_signed {
                        (self.signed_elements(a, size), self.signed_elements(b, size))
                    } else {
                        (self.elements(a, size), self.elements(b, size))
                    };
                    let (low, high) = limits(size, is_signed);
                    let values = x
                        .into_iter()
                        .zip(y)
                        .map(|(p, q)| match what {
                            "add" => self.bin(BinOp::Add, p, q),
                            "sub" => self.bin(BinOp::Sub, p, q),
                            "addu" | "adds" => {
                                let all = self.bin(BinOp::Add, p, q);
                                self.keep(all, low, high)
                            }
                            "subu" | "subs" => {
                                let all = self.bin(BinOp::Sub, p, q);
                                self.keep(all, low, high)
                            }
                            "maxu" | "maxs" => self.intrinsic("llvm.smax.i64", I64, vec![(I64, p), (I64, q)]),
                            "minu" | "mins" => self.intrinsic("llvm.smin.i64", I64, vec![(I64, p), (I64, q)]),
                            "avgu" | "avgs" => {
                                let all = self.bin(BinOp::Add, p, q);
                                let all = self.bin(BinOp::Add, all, int(1));
                                self.bin(BinOp::AShr, all, int(1))
                            }
                            _ => {
                                let by = self.bin(BinOp::And, q, int(u64::from(bits - 1)));
                                match what {
                                    "rol" => {
                                        let back = self.bin(BinOp::Sub, int(u64::from(bits)), by.clone());
                                        let (left, right) = (self.bin(BinOp::Shl, p.clone(), by), self.bin(BinOp::LShr, p, back));
                                        self.bin(BinOp::Or, left, right)
                                    }
                                    "shl" => self.bin(BinOp::Shl, p, by),
                                    "shr" => self.bin(BinOp::LShr, p, by),
                                    _ => self.bin(BinOp::AShr, p, by),
                                }
                            }
                        })
                        .collect();
                    self.set_elements(d, size, values);
                } else {
                    match code {
                        384 | 1408 => {
                            let (x, y) = (self.elements(a, 4), self.elements(b, 4));
                            let values = x
                                .into_iter()
                                .zip(y)
                                .map(|(p, q)| {
                                    let is = if code == 384 {
                                        let all = self.bin(BinOp::Add, p, q);
                                        self.cmp(ICond::Ugt, all, int(0xffff_ffff))
                                    } else {
                                        self.cmp(ICond::Uge, p, q)
                                    };
                                    self.bit(is)
                                })
                                .collect();
                            self.set_elements(d, 4, values);
                        }
                        452 | 708 | 1036 | 1100 => {
                            // The register as one number, its first byte the highest, moved by
                            // bits or by bytes as the last byte of the second says.
                            let by = self.narrow(8, self.lay.v + 16 * u64::from(b) + 15);
                            let by = if matches!(code, 452 | 708) {
                                self.bin(BinOp::And, by, int(7))
                            } else {
                                let bytes = self.bin(BinOp::LShr, by, int(3));
                                let bytes = self.bin(BinOp::And, bytes, int(15));
                                self.bin(BinOp::Shl, bytes, int(3))
                            };
                            let by = self.cast(Cast::ZExt, I64, by, I128);
                            let x = self.v(a);
                            let x = self.intrinsic("llvm.bswap.i128", I128, vec![(I128, x)]);
                            let moved = self.bin_of(I128, if matches!(code, 452 | 1036) { BinOp::Shl } else { BinOp::LShr }, x, by);
                            let value = self.intrinsic("llvm.bswap.i128", I128, vec![(I128, moved)]);
                            self.set_v(d, value);
                        }
                        1028 | 1092 | 1156 | 1220 | 1284 => {
                            let (x, y) = (self.v(a), self.v(b));
                            let value = match code {
                                1028 => self.bin_of(I128, BinOp::And, x, y),
                                1092 => {
                                    let y = self.bin_of(I128, BinOp::Xor, y, Operand::Int(-1));
                                    self.bin_of(I128, BinOp::And, x, y)
                                }
                                1156 => self.bin_of(I128, BinOp::Or, x, y),
                                1220 => self.bin_of(I128, BinOp::Xor, x, y),
                                _ => {
                                    let either = self.bin_of(I128, BinOp::Or, x, y);
                                    self.bin_of(I128, BinOp::Xor, either, Operand::Int(-1))
                                }
                            };
                            self.set_v(d, value);
                        }
                        1540 => {
                            let vscr = self.narrow(32, self.lay.vscr);
                            self.set_elements(d, 4, vec![int(0), int(0), int(0), vscr]);
                        }
                        1604 => {
                            let y = self.elements(b, 4);
                            let vscr = self.bin(BinOp::And, y[3].clone(), int(0x0001_0001));
                            self.put_narrow(32, self.lay.vscr, vscr);
                            return true;
                        }
                        8 | 520 | 264 | 776 | 72 | 584 | 328 | 840 => {
                            // The products of every other element, each twice its size.
                            let size = if matches!(code, 8 | 520 | 264 | 776) { 1 } else { 2 };
                            let is_signed = matches!(code, 264 | 776 | 328 | 840);
                            let odd = usize::from(matches!(code, 8 | 264 | 72 | 328));
                            let (x, y) = if is_signed {
                                (self.signed_elements(a, size), self.signed_elements(b, size))
                            } else {
                                (self.elements(a, size), self.elements(b, size))
                            };
                            let values = (0..8 / size as usize)
                                .map(|n| self.bin(BinOp::Mul, x[2 * n + odd].clone(), y[2 * n + odd].clone()))
                                .collect();
                            self.set_elements(d, 2 * size, values);
                        }
                        10 | 74 | 1034 | 1098 => {
                            let (x, y) = (self.floats(a), self.floats(b));
                            let values = x
                                .into_iter()
                                .zip(y)
                                .map(|(p, q)| {
                                    let value = match code {
                                        10 => self.bin_of(F32, BinOp::FAdd, p.clone(), q.clone()),
                                        74 => self.bin_of(F32, BinOp::FSub, p.clone(), q.clone()),
                                        _ => {
                                            // The greater or the lesser; of two zeros, the one
                                            // whose sign says so.
                                            let (first, sign_of) =
                                                if code == 1034 { (FCond::Ogt, q.clone()) } else { (FCond::Olt, p.clone()) };
                                            let (beyond, same) = (
                                                self.fcmp(F32, first, p.clone(), q.clone()),
                                                self.fcmp(F32, FCond::Oeq, p.clone(), q.clone()),
                                            );
                                            let sign = self.cast(Cast::Bitcast, F32, sign_of, I32);
                                            let negative: Operand = self.b.icmp(self.block, ICond::Slt, I32, sign, int(0), "is").into();
                                            let tied = self.both(same, negative);
                                            let is = self.any(beyond, tied);
                                            self.select_of(F32, is, p.clone(), q.clone())
                                        }
                                    };
                                    self.vector_float(value, &[p, q])
                                })
                                .collect();
                            self.set_elements(d, 4, values);
                        }
                        266 | 330 | 522 | 586 | 650 | 714 => {
                            let y = self.floats(b);
                            let values = y
                                .into_iter()
                                .map(|p| {
                                    let one = |lift: &mut Self, name: &str, of: Operand| lift.intrinsic(name, F32, vec![(F32, of)]);
                                    let value = match code {
                                        266 => self.bin_of(F32, BinOp::FDiv, Operand::Float(1.0), p.clone()),
                                        330 => {
                                            let root = one(self, "llvm.sqrt.f32", p.clone());
                                            self.bin_of(F32, BinOp::FDiv, Operand::Float(1.0), root)
                                        }
                                        522 => one(self, "llvm.nearbyint.f32", p.clone()),
                                        586 => one(self, "llvm.trunc.f32", p.clone()),
                                        650 => one(self, "llvm.ceil.f32", p.clone()),
                                        _ => one(self, "llvm.floor.f32", p.clone()),
                                    };
                                    self.vector_float(value, &[p.clone(), p])
                                })
                                .collect();
                            self.set_elements(d, 4, values);
                        }
                        778 | 842 => {
                            let y = if code == 842 { self.signed_elements(b, 4) } else { self.elements(b, 4) };
                            let scale = f64::from(1u32 << immediate);
                            let values = y
                                .into_iter()
                                .map(|p| {
                                    let value = self.cast(Cast::SIToFP, I64, p, F64);
                                    let value = self.fbin(BinOp::FDiv, value, Operand::Float(scale));
                                    let value = self.cast(Cast::FPTrunc, F64, value, F32);
                                    self.float_word(value)
                                })
                                .collect();
                            self.set_elements(d, 4, values);
                        }
                        906 | 970 => {
                            let y = self.floats(b);
                            let scale = f64::from(1u32 << immediate);
                            let (least, most, low, high) =
                                if code == 906 { (-1.0, 4.3e9, u32s.0, u32s.1) } else { (-2.2e9, 2.2e9, i32s.0, i32s.1) };
                            let values = y
                                .into_iter()
                                .map(|p| {
                                    let wide = self.cast(Cast::FPExt, F32, p, F64);
                                    let scaled = self.fbin(BinOp::FMul, wide, Operand::Float(scale));
                                    let none = self.fcmp(F64, FCond::Uno, scaled.clone(), scaled.clone());
                                    let (under, over) = (
                                        self.fcmp(F64, FCond::Olt, scaled.clone(), Operand::Float(least)),
                                        self.fcmp(F64, FCond::Ogt, scaled.clone(), Operand::Float(most)),
                                    );
                                    let within = self.select_of(F64, over, Operand::Float(most), scaled);
                                    let within = self.select_of(F64, under, Operand::Float(least), within);
                                    let within = self.select_of(F64, none.clone(), Operand::Float(0.0), within);
                                    let whole = self.cast(Cast::FPToSI, F64, within, I64);
                                    let kept = self.keep(whole, low, high);
                                    self.select(none, int(0), kept)
                                })
                                .collect();
                            self.set_elements(d, 4, values);
                        }
                        12 | 268 | 76 | 332 | 140 | 396 => {
                            // The elements of one half of two registers, by turns.
                            let (size, low) = match code {
                                12 => (1, false),
                                268 => (1, true),
                                76 => (2, false),
                                332 => (2, true),
                                140 => (4, false),
                                _ => (4, true),
                            };
                            let (x, y) = (self.elements(a, size), self.elements(b, size));
                            let count = 16 / size as usize;
                            let from = if low { count / 2 } else { 0 };
                            let values =
                                (0..count).map(|n| if n % 2 == 0 { x[from + n / 2].clone() } else { y[from + n / 2].clone() }).collect();
                            self.set_elements(d, size, values);
                        }
                        524 | 588 | 652 => {
                            let size = sized(code, 524).unwrap_or(4);
                            let count = 16 / size;
                            let y = self.elements(b, size);
                            let one = y[(immediate & (count - 1)) as usize].clone();
                            self.set_elements(d, size, vec![one; count as usize]);
                        }
                        780 | 844 | 908 => {
                            let size = sized(code, 780).unwrap_or(4);
                            self.set_elements(d, size, vec![signed(spread); 16 / size as usize]);
                        }
                        14 | 78 | 142 | 206 | 270 | 334 | 398 | 462 => {
                            // Two registers' elements packed to half their size: cut, or kept
                            // within the smaller's limits.
                            let size = if matches!(code, 14 | 142 | 270 | 398) { 2 } else { 4 };
                            let from_signed = matches!(code, 270 | 334 | 398 | 462);
                            let to_signed = matches!(code, 398 | 462);
                            let (x, y) = if from_signed {
                                (self.signed_elements(a, size), self.signed_elements(b, size))
                            } else {
                                (self.elements(a, size), self.elements(b, size))
                            };
                            let (low, high) = limits(size / 2, to_signed);
                            let values = x
                                .into_iter()
                                .chain(y)
                                .map(|value| if matches!(code, 14 | 78) { value } else { self.keep(value, low, high) })
                                .collect();
                            self.set_elements(d, size / 2, values);
                        }
                        526 | 654 | 590 | 718 => {
                            let size = if matches!(code, 526 | 654) { 1 } else { 2 };
                            let y = self.signed_elements(b, size);
                            let count = 8 / size as usize;
                            let from = if matches!(code, 654 | 718) { count } else { 0 };
                            self.set_elements(d, 2 * size, y[from..from + count].to_vec());
                        }
                        code => {
                            let kind = code & 0x3ff;
                            let (size, what) = match kind {
                                6 => (1, "eq"),
                                70 => (2, "eq"),
                                134 => (4, "eq"),
                                518 => (1, "gtu"),
                                582 => (2, "gtu"),
                                646 => (4, "gtu"),
                                774 => (1, "gts"),
                                838 => (2, "gts"),
                                902 => (4, "gts"),
                                198 => (4, "feq"),
                                454 => (4, "fge"),
                                710 => (4, "fgt"),
                                _ => return false,
                            };
                            let truths: Vec<Operand> = if what.starts_with('f') {
                                let (x, y) = (self.floats(a), self.floats(b));
                                let cond = match what {
                                    "feq" => FCond::Oeq,
                                    "fge" => FCond::Oge,
                                    _ => FCond::Ogt,
                                };
                                x.into_iter().zip(y).map(|(p, q)| self.fcmp(F32, cond, p, q)).collect()
                            } else {
                                let (x, y) = if what == "gts" {
                                    (self.signed_elements(a, size), self.signed_elements(b, size))
                                } else {
                                    (self.elements(a, size), self.elements(b, size))
                                };
                                let cond = match what {
                                    "eq" => ICond::Eq,
                                    "gtu" => ICond::Ugt,
                                    _ => ICond::Sgt,
                                };
                                x.into_iter().zip(y).map(|(p, q)| self.cmp(cond, p, q)).collect()
                            };
                            if code & 0x400 != 0 {
                                let (mut all, mut none) = (Operand::TRUE, Operand::TRUE);
                                for truth in &truths {
                                    all = self.both(all, truth.clone());
                                    let not = self.bin_of(I1, BinOp::Xor, truth.clone(), Operand::TRUE);
                                    none = self.both(none, not);
                                }
                                let (all, none) = (self.bit(all), self.bit(none));
                                let (all, none) = (self.bin(BinOp::Shl, all, int(3)), self.bin(BinOp::Shl, none, int(1)));
                                compared = Some(self.bin(BinOp::Or, all, none));
                            }
                            let values = truths.into_iter().map(|truth| self.select(truth, signed(-1), int(0))).collect();
                            self.set_elements(d, size, values);
                        }
                    }
                }
            }
        }
        if let Some(over) = self.over.take() {
            let vscr = self.narrow(32, self.lay.vscr);
            let over = self.bit(over);
            let vscr = self.bin(BinOp::Or, vscr, over);
            self.put_narrow(32, self.lay.vscr, vscr);
        }
        if let Some(bits) = compared {
            self.field(6, bits);
        }
        true
    }
}

/// Lifts the function of the code that is entered at `entry`, as a function named `name`.
///
/// `word` reads the code; `starts` says of an address that it is another function's start, which
/// a jump there leaves this one for; at most `most` instructions are taken, and what is past
/// them is left where the thread gets there. `ran` names a global of bytes and a place in it
/// that the function sets when it is first entered.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn piece(
    layout: &Layout,
    name: &str,
    entry: u64,
    word: &dyn Fn(u64) -> Option<u32>,
    starts: &dyn Fn(u64) -> bool,
    most: usize,
    ran: Option<(&str, u64)>,
) -> Piece {
    // The instructions reached without a call, and the places among them something branches to.
    let mut code: BTreeMap<u64, u32> = BTreeMap::new();
    let mut heads: BTreeSet<u64> = BTreeSet::from([entry]);
    let mut calls = BTreeSet::new();
    let mut work = vec![entry];
    while let Some(mut at) = work.pop() {
        while !code.contains_key(&at) && code.len() < most {
            let Some(w) = word(at) else { break };
            code.insert(at, w);
            let flow = flow(w, at);
            if let Some(target) = flow.target {
                if flow.links || (target != entry && starts(target)) {
                    calls.insert(target);
                } else if word(target).is_some() {
                    heads.insert(target);
                    work.push(target);
                }
            }
            if flow.ends {
                heads.insert(at + 4);
            }
            if !flow.falls {
                break;
            }
            at += 4;
        }
    }
    heads.retain(|head| code.contains_key(head));
    let mut b = FunctionBuilder::new(name, FnType::new(I32, vec![Type::Ptr]), &["ppu"]);
    b.set_address(entry);
    let first = b.block("entry");
    let ppu = b.param(0);
    let mut checks: BTreeMap<u64, BlockId> = BTreeMap::new();
    for &head in &heads {
        b.address = Some(head);
        checks.insert(head, b.block(&format!("at.{head:x}")));
    }
    let mut lift = Lift {
        b,
        lay: layout,
        ppu,
        entry: first,
        block: first,
        bails: Vec::new(),
        index: 0,
        scratch: None,
        over: None,
        declarations: BTreeMap::new(),
    };
    let mut left = Vec::new();
    let mut pending = heads.clone();
    while let Some(head) = pending.pop_first() {
        let body = lift.b.block("body");
        lift.block = body;
        lift.bails.clear();
        let (mut count, mut at) = (0u64, head);
        loop {
            let w = code[&at];
            lift.b.address = Some(at);
            lift.index = count;
            let next = at + 4;
            let flow = flow(w, at);
            if flow.ends {
                count += 1;
                // Where the thread goes on within the function is a block of it; anywhere else
                // it leaves for.
                let within = |lift: &mut Lift<'_>, to: u64| match checks.get(&to) {
                    Some(&block) => block,
                    None => {
                        let (from, stub) = (lift.block, lift.b.block("out"));
                        lift.block = stub;
                        lift.leave(int(to), ON);
                        lift.block = from;
                        stub
                    }
                };
                match w >> 26 {
                    17 => lift.leave(int(next), CALL),
                    18 => {
                        let target = flow.target.unwrap_or(next);
                        if flow.links {
                            lift.put(I64, layout.lr, int(next));
                            lift.leave(int(target), ON);
                        } else {
                            match checks.get(&target) {
                                Some(&block) => lift.b.terminate(lift.block, Terminator::Br(block)),
                                None => lift.leave(int(target), ON),
                            }
                        }
                    }
                    16 => {
                        let target = flow.target.unwrap_or(next);
                        let taken = lift.taken(w, true);
                        if flow.links {
                            lift.put(I64, layout.lr, int(next));
                        }
                        // A branch that links leaves, for the run to see where it goes.
                        let (then, els) = if flow.links {
                            let (from, stub) = (lift.block, lift.b.block("out"));
                            lift.block = stub;
                            lift.leave(int(target), ON);
                            lift.block = from;
                            (stub, within(&mut lift, next))
                        } else {
                            (within(&mut lift, target), within(&mut lift, next))
                        };
                        let terminator = match taken {
                            Some(taken) => Terminator::CondBr { cond: taken, then, els },
                            None => Terminator::Br(then),
                        };
                        lift.b.terminate(lift.block, terminator);
                    }
                    _ => {
                        // To where `lr` or `ctr` says, as it was before the branch linked.
                        let to_lr = w >> 1 & 0x3ff == 16;
                        let target = lift.get(I64, if to_lr { layout.lr } else { layout.ctr });
                        let target = lift.bin(BinOp::And, target, signed(!3));
                        let taken = lift.taken(w, to_lr);
                        if flow.links {
                            lift.put(I64, layout.lr, int(next));
                        }
                        let (from, stub) = (lift.block, lift.b.block("out"));
                        lift.block = stub;
                        lift.leave(target, ON);
                        lift.block = from;
                        let terminator = match taken {
                            Some(taken) => Terminator::CondBr { cond: taken, then: stub, els: within(&mut lift, next) },
                            None => Terminator::Br(stub),
                        };
                        lift.b.terminate(lift.block, terminator);
                    }
                }
                break;
            }
            if !lift.simple(w) {
                // The interpreter runs this one, and the thread comes back in at the next.
                left.push(w);
                lift.leave(int(at), ONE);
                if code.contains_key(&next) && !checks.contains_key(&next) {
                    lift.b.address = Some(next);
                    checks.insert(next, lift.b.block(&format!("at.{next:x}")));
                    pending.insert(next);
                }
                break;
            }
            count += 1;
            at = next;
            if let Some(&block) = checks.get(&at) {
                lift.b.terminate(lift.block, Terminator::Br(block));
                break;
            }
            if !code.contains_key(&at) {
                lift.leave(int(at), ON);
                break;
            }
        }
        // The block's count, before it runs: it does not where that passes the limit.
        lift.b.address = Some(head);
        lift.block = checks[&head];
        if count == 0 {
            lift.b.terminate(lift.block, Terminator::Br(body));
        } else {
            let (steps, limit) = (lift.get(I64, layout.steps), lift.get(I64, layout.limit));
            let after = lift.bin(BinOp::Add, steps, int(count));
            let fits = lift.cmp(ICond::Ule, after.clone(), limit);
            let (go, spent) = (lift.b.block("go"), lift.b.block("spent"));
            lift.b.terminate(lift.block, Terminator::CondBr { cond: fits, then: go, els: spent });
            lift.block = go;
            lift.put(I64, layout.steps, after);
            lift.b.terminate(go, Terminator::Br(body));
            lift.block = spent;
            lift.leave(int(head), ONE);
        }
        // An instruction left to the interpreter part of the way: the count is of those before it.
        for (block, index) in std::mem::take(&mut lift.bails) {
            lift.block = block;
            let steps = lift.get(I64, layout.steps);
            let steps = lift.bin(BinOp::Sub, steps, int(count - index));
            lift.put(I64, layout.steps, steps);
            lift.leave(int(head + 4 * index), ONE);
        }
    }
    // Where it starts: at the block the counter names.
    lift.b.address = Some(entry);
    lift.block = first;
    if let Some((global, index)) = ran {
        let flag = Operand::Address { global: global.to_owned(), offset: index as i64 };
        lift.b.push(first, Inst::Store { ty: I8, value: int(1), ptr: flag, align: 1, volatile: false }, "");
    }
    let pc = lift.get(I32, layout.pc);
    let stray = lift.b.block("stray");
    lift.b.terminate(stray, Terminator::Ret(Some((I32, int(u64::from(ONE))))));
    let cases = checks.iter().map(|(&head, &block)| (i128::from(head), block)).collect();
    lift.b.terminate(first, Terminator::Switch { ty: I32, value: pc, default: stray, cases });
    let mut covers: Vec<(u64, u64)> = Vec::new();
    for &at in code.keys() {
        match covers.last_mut() {
            Some((start, size)) if *start + *size == at => *size += 4,
            _ => covers.push((at, 4)),
        }
    }
    let declarations = lift
        .declarations
        .iter()
        .map(|(name, ty)| Declaration { name: name.clone(), ty: ty.clone(), conv: CallConv::C, attrs: Vec::new() })
        .collect();
    Piece {
        heads: checks.keys().copied().collect(),
        covers,
        calls: calls.into_iter().collect(),
        function: lift.b.finish(),
        declarations,
        left,
    }
}
