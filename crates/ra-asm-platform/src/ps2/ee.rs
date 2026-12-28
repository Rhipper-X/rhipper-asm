//! The Emotion Engine's core as the processor itself: the R5900's instructions run one at a time
//! from the console's memory, with coprocessor 0, its exceptions and its address translation.
//!
//! This is what a ROM needs, whose first instruction is the reset vector's and whose kernel takes
//! the interrupts and fills the TLB. A lone program, whose kernel is answered, runs lifted.
//!
//! The registers are 128 bits wide; the integer instructions of MIPS III see their low half and
//! leave the high one, and the multimedia instructions see all of it as lanes.

use super::float;
use super::native::{Link, Offsets, Processor};
use super::vu::Vu;

/// What the core reaches outside itself, by physical address (the scratchpad at
/// [`super::SCRATCHPAD`]). An access is aligned to its size.
pub trait Bus {
    fn read8(&mut self, at: u32) -> u8;
    fn read16(&mut self, at: u32) -> u16;
    fn read32(&mut self, at: u32) -> u32;
    fn read64(&mut self, at: u32) -> u64;
    fn read128(&mut self, at: u32) -> u128;
    fn write8(&mut self, at: u32, value: u8);
    fn write16(&mut self, at: u32, value: u16);
    fn write32(&mut self, at: u32, value: u32);
    fn write64(&mut self, at: u32, value: u64);
    fn write128(&mut self, at: u32, value: u128);
    /// The interrupt lines as the cause register has them: bit 10 the interrupt controller's, bit
    /// 11 the DMA controller's.
    fn lines(&self) -> u32;
    /// The condition `bc0t` tests: every DMA channel `D_PCR` names is done.
    fn dma_done(&self) -> bool;
    /// VU0, which coprocessor 2's instructions run on.
    fn vu0(&mut self) -> &mut Vu;
}

/// Coprocessor 0's registers, by number.
pub mod cop0 {
    pub const INDEX: usize = 0;
    pub const RANDOM: usize = 1;
    pub const ENTRY_LO0: usize = 2;
    pub const ENTRY_LO1: usize = 3;
    pub const CONTEXT: usize = 4;
    pub const PAGE_MASK: usize = 5;
    pub const WIRED: usize = 6;
    pub const BAD_ADDRESS: usize = 8;
    pub const COUNT: usize = 9;
    pub const ENTRY_HI: usize = 10;
    pub const COMPARE: usize = 11;
    pub const STATUS: usize = 12;
    pub const CAUSE: usize = 13;
    pub const EPC: usize = 14;
    pub const PRID: usize = 15;
    pub const CONFIG: usize = 16;
    pub const ERROR_EPC: usize = 30;
}
use cop0::{
    BAD_ADDRESS, CAUSE, COMPARE, CONFIG, CONTEXT, COUNT, ENTRY_HI, ENTRY_LO0, ENTRY_LO1, EPC, ERROR_EPC, INDEX, PAGE_MASK, PRID, RANDOM,
    STATUS, WIRED,
};

/// The status register's bits.
const IE: u32 = 1;
const EXL: u32 = 1 << 1;
const ERL: u32 = 1 << 2;
const USER: u32 = 3 << 3;
const EIE: u32 = 1 << 16;
const EDI: u32 = 1 << 17;
const BEV: u32 = 1 << 22;
/// The cause register's: the delay slot, the timer's line.
const BD: u32 = 1 << 31;
const TIMER: u32 = 1 << 15;

/// The exception codes.
const INTERRUPT: u32 = 0;
const TLB_MODIFIED: u32 = 1;
const TLB_LOAD: u32 = 2;
const TLB_STORE: u32 = 3;
const ADDRESS_LOAD: u32 = 4;
const ADDRESS_STORE: u32 = 5;
const SYSCALL: u32 = 8;
const BREAK: u32 = 9;
const RESERVED: u32 = 10;
const UNUSABLE: u32 = 11;
const OVERFLOW: u32 = 12;
const TRAP: u32 = 13;

/// Why an instruction did not finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Code(u32),
    /// An address no entry of the TLB has: its handler has a vector of its own.
    Refill(u32),
    /// A coprocessor the status register leaves off.
    Unusable(u32),
}

/// A page of the address space as the TLB maps it: its physical page, and what may be done.
const VALID: u32 = 1;
const DIRTY: u32 = 2;
/// An entry has the page, valid or not.
const PRESENT: u32 = 4;

#[derive(Debug, Clone, Copy, Default)]
struct Entry {
    mask: u32,
    hi: u32,
    lo: [u32; 2],
}

impl Entry {
    fn global(self) -> bool {
        self.lo[0] & self.lo[1] & 1 != 0
    }

    /// The first page of the pair and the pages each half has.
    fn pages(self) -> (u32, u32) {
        // The scratchpad is one page of 16 KiB, whatever the mask says.
        let each = if self.lo[0] >> 31 != 0 { 2 } else { (self.mask >> 13) + 1 };
        ((self.hi >> 12) & !(2 * each - 1), each)
    }
}

pub struct Ee {
    pub r: [u128; 32],
    pub hi: u128,
    pub lo: u128,
    pub sa: u32,
    /// The instruction to run, and the one after it: a branch changes the second.
    pub pc: u32,
    pub next: u32,
    slot: bool,
    pub cop0: [u32; 32],
    pub f: [u32; 32],
    pub acc: u32,
    /// The float unit's control register but for its condition, which is [`Self::condition`].
    pub fcr31: u32,
    pub condition: u8,
    /// What compiled code reaches beside the registers.
    pub link: Link,
    tlb: [Entry; 48],
    /// What the TLB maps, a word a page of the whole address space.
    pages: Vec<u32>,
    /// The instructions run.
    pub steps: u64,
    /// The last exceptions but the system calls and interrupts: the code, the instruction, the
    /// address it was about, and the registers there.
    pub faults: std::collections::VecDeque<(u32, u32, u32, [u32; 32])>,
}

impl Default for Ee {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether an instruction changes nothing but the general registers and where the run goes on: the
/// bytes it reads from memory, if any.
fn looks(word: u32) -> Option<Option<u32>> {
    let plain = match word >> 26 {
        0 => matches!(
            word & 63,
            0 | 2..=4 | 6..=8 | 0xa | 0xb | 0xf | 0x14 | 0x16 | 0x17 | 0x21 | 0x23..=0x27 | 0x2a | 0x2b | 0x2d | 0x2f | 0x38 | 0x3a..=0x3c | 0x3e | 0x3f
        ),
        1 => word >> 16 & 31 < 4,
        2..=7 | 9..=15 | 0x14..=0x17 | 0x19 => true,
        0x20 | 0x24 => return Some(Some(1)),
        0x21 | 0x25 => return Some(Some(2)),
        0x23 | 0x27 => return Some(Some(4)),
        0x37 => return Some(Some(8)),
        0x1e => return Some(Some(16)),
        _ => false,
    };
    plain.then_some(None)
}

fn sext32(value: u32) -> u64 {
    i64::from(value.cast_signed()).cast_unsigned()
}

fn bits(value: u128, lane: usize, width: usize) -> u32 {
    let shifted = (value >> (lane * width)) as u32;
    if width == 32 { shifted } else { shifted & ((1 << width) - 1) }
}

/// The value a lane of `width` bits has as a signed number.
fn signed(value: u32, width: usize) -> i64 {
    i64::from((value << (32 - width)).cast_signed() >> (32 - width))
}

/// Each lane of `width` bits of the two, through `with`.
fn lanes(a: u128, b: u128, width: usize, with: impl Fn(u32, u32) -> i64) -> u128 {
    let mask = (1u128 << width) - 1;
    (0..128 / width).fold(0, |out, lane| {
        let value = with(bits(a, lane, width), bits(b, lane, width));
        out | ((value as u128 & mask) << (lane * width))
    })
}

fn signed_lanes(a: u128, b: u128, width: usize, with: impl Fn(i64, i64) -> i64) -> u128 {
    lanes(a, b, width, |a, b| with(signed(a, width), signed(b, width)))
}

/// The lanes of one half of each, those of `b` first: `pextl` and `pextu`.
fn interleave(a: u128, b: u128, width: usize, upper: bool) -> u128 {
    let count = 64 / width;
    let from = if upper { count } else { 0 };
    (0..count).fold(0, |out, lane| {
        out | u128::from(bits(b, from + lane, width)) << (2 * lane * width)
            | u128::from(bits(a, from + lane, width)) << ((2 * lane + 1) * width)
    })
}

/// The even lanes of each, those of `b` in the low half: `ppac`.
fn pack(a: u128, b: u128, width: usize) -> u128 {
    let count = 64 / width;
    (0..count).fold(0, |out, lane| {
        out | u128::from(bits(b, 2 * lane, width)) << (lane * width) | u128::from(bits(a, 2 * lane, width)) << ((count + lane) * width)
    })
}

/// The halfwords of `value` in the order `from` names.
fn halves(value: u128, from: [usize; 8]) -> u128 {
    from.into_iter().enumerate().fold(0, |out, (to, from)| out | u128::from(bits(value, from, 16)) << (16 * to))
}

fn words(value: u128, from: [usize; 4]) -> u128 {
    from.into_iter().enumerate().fold(0, |out, (to, from)| out | u128::from(bits(value, from, 32)) << (32 * to))
}

/// The two 32-bit results of a multiplication or a division, each sign-extended to 64.
fn wide(low: u32, high: u32) -> (u64, u64) {
    (sext32(low), sext32(high))
}

fn divide(n: u32, d: u32) -> (u32, u32) {
    let (a, b) = (n.cast_signed(), d.cast_signed());
    if b == 0 { (if a >= 0 { u32::MAX } else { 1 }, n) } else { (a.wrapping_div(b).cast_unsigned(), a.wrapping_rem(b).cast_unsigned()) }
}

fn divide_unsigned(n: u32, d: u32) -> (u32, u32) {
    if d == 0 { (u32::MAX, n) } else { (n / d, n % d) }
}

/// `half` of a 128-bit register replaced.
fn with_half(value: u128, upper: bool, half: u64) -> u128 {
    if upper { value & u128::from(u64::MAX) | u128::from(half) << 64 } else { value & !u128::from(u64::MAX) | u128::from(half) }
}

impl Ee {
    pub fn new() -> Self {
        let mut cop0 = [0; 32];
        cop0[STATUS] = BEV | ERL | 0x7000_0000;
        cop0[PRID] = 0x2e20;
        cop0[CONFIG] = 0x440;
        cop0[RANDOM] = 47;
        Self {
            r: [0; 32],
            hi: 0,
            lo: 0,
            sa: 0,
            pc: 0xbfc0_0000,
            next: 0xbfc0_0004,
            slot: false,
            cop0,
            f: [0; 32],
            acc: 0,
            fcr31: 0x0100_0001,
            condition: 0,
            link: Link::new(Processor::Main),
            tlb: [Entry::default(); 48],
            pages: vec![0; 1 << 20],
            steps: 0,
            faults: std::collections::VecDeque::new(),
        }
    }

    pub const OFFSETS: Offsets = {
        use std::mem::offset_of;
        let link = offset_of!(Self, link);
        Offsets {
            of: Processor::Main,
            general: offset_of!(Self, r),
            hi: offset_of!(Self, hi),
            lo: offset_of!(Self, lo),
            float: offset_of!(Self, f),
            accumulator: offset_of!(Self, acc),
            control: offset_of!(Self, fcr31),
            condition: offset_of!(Self, condition),
            pc: offset_of!(Self, pc),
            reads: link + offset_of!(Link, reads),
            writes: link + offset_of!(Link, writes),
            value: link + offset_of!(Link, value),
            left: link + offset_of!(Link, left),
            stopped: link + offset_of!(Link, stopped),
            load: link + offset_of!(Link, load),
            store: link + offset_of!(Link, store),
            step: link + offset_of!(Link, step),
            chain: link + offset_of!(Link, chain),
            pending: link + offset_of!(Link, pending),
            way_out: link + offset_of!(Link, way_out),
            status: offset_of!(Self, cop0) + 4 * STATUS,
        }
    };

    /// The physical address an access reaches, or none where it raises an exception.
    pub(super) fn reach(&mut self, address: u32, size: u32, store: bool) -> Option<u32> {
        if size == 16 { self.physical(address & !15, store).ok() } else { self.address(address, size, store).ok() }
    }

    /// Where the instruction at `address` is in memory, with no exception where it is nowhere.
    pub(super) fn place(&self, address: u32) -> Option<u32> {
        if address >> 30 == 2 {
            return Some(address & 0x1fff_ffff);
        }
        if address < 0x8000_0000 && self.cop0[STATUS] & ERL != 0 {
            return Some(if address >> 28 == 7 { address } else { address & 0x1fff_ffff });
        }
        let page = self.pages[(address >> 12) as usize];
        (page & VALID != 0).then_some(page & 0xffff_f000 | address & 0xfff)
    }

    /// The word of code at `address`, of the memories code is compiled from: the RAM and the ROM.
    pub(super) fn code(&self, bus: &mut impl Bus, address: u32) -> Option<u32> {
        let at = self.place(address)?;
        (u64::from(at) < super::RAM_SIZE || at >> 22 == 0x7f).then(|| bus.read32(at))
    }

    /// Goes on at `address`, which is no branch's slot.
    pub(super) fn stand(&mut self, address: u32) {
        self.pc = address;
        self.next = address.wrapping_add(4);
        self.slot = false;
    }

    /// Whether the next instruction is no branch's slot and the one after follows it.
    pub(super) fn straight(&self) -> bool {
        !self.slot && self.next == self.pc.wrapping_add(4)
    }

    /// Whether the float unit is on.
    pub(super) fn floats(&self) -> bool {
        self.cop0[STATUS] & 1 << 29 != 0
    }

    /// The mapping of the address space is another.
    fn moved(&mut self) {
        self.link.forget();
        self.link.remapped = true;
        self.link.pending = 1;
    }

    fn low(&self, n: usize) -> u64 {
        self.r[n] as u64
    }

    fn set(&mut self, n: usize, value: u64) {
        if n != 0 {
            self.r[n] = with_half(self.r[n], false, value);
        }
    }

    fn set_wide(&mut self, n: usize, value: u128) {
        if n != 0 {
            self.r[n] = value;
        }
    }

    fn kernel(&self) -> bool {
        self.cop0[STATUS] & (USER | EXL | ERL) != self.cop0[STATUS] & USER || self.cop0[STATUS] & USER == 0
    }

    /// The physical address of `address`, for a store or a load.
    #[inline]
    fn physical(&mut self, address: u32, store: bool) -> Result<u32, Fault> {
        if address & 0xc000_0000 == 0x8000_0000 {
            return Ok(address & 0x1fff_ffff);
        }
        // With an error's level set the low half of the space is the memory itself.
        if address < 0x8000_0000 && self.cop0[STATUS] & ERL != 0 {
            return Ok(if address >> 28 == 7 { address } else { address & 0x1fff_ffff });
        }
        let page = self.pages[(address >> 12) as usize];
        if page & VALID != 0 && (!store || page & DIRTY != 0) {
            return Ok(page & 0xffff_f000 | address & 0xfff);
        }
        self.bad(address);
        let code = if store { TLB_STORE } else { TLB_LOAD };
        Err(if page & PRESENT == 0 { Fault::Refill(code) } else { Fault::Code(if page & VALID != 0 { TLB_MODIFIED } else { code }) })
    }

    /// Notes the address an exception is about, where a handler of the TLB's looks for it.
    fn bad(&mut self, address: u32) {
        self.cop0[BAD_ADDRESS] = address;
        self.cop0[CONTEXT] = self.cop0[CONTEXT] & 0xff80_0000 | (address >> 9) & 0x007f_fff0;
        self.cop0[ENTRY_HI] = self.cop0[ENTRY_HI] & 0xff | address & 0xffff_e000;
    }

    #[inline]
    fn address(&mut self, address: u32, size: u32, store: bool) -> Result<u32, Fault> {
        if address & (size - 1) != 0 {
            self.cop0[BAD_ADDRESS] = address;
            return Err(Fault::Code(if store { ADDRESS_STORE } else { ADDRESS_LOAD }));
        }
        self.physical(address, store)
    }

    /// Lays what `entry` maps into the pages, or takes it out.
    fn map(&mut self, entry: Entry, there: bool) {
        if !entry.global() && entry.hi & 0xff != self.cop0[ENTRY_HI] & 0xff {
            return;
        }
        let (first, each) = entry.pages();
        for half in 0..2 {
            let lo = entry.lo[half as usize];
            // The scratchpad's entry names no memory: the core has it inside.
            let scratchpad = entry.lo[0] & (1 << 31) != 0;
            let physical = if scratchpad { super::SCRATCHPAD as u32 >> 12 } else { (lo >> 6) & 0xf_ffff & !(each - 1) };
            let valid = if lo & 2 != 0 { VALID } else { 0 } | if lo & 4 != 0 { DIRTY } else { 0 } | PRESENT;
            for page in 0..each {
                let within = if scratchpad { (half * each + page) & 3 } else { page };
                let at = first + half * each + page;
                self.pages[(at & 0xf_ffff) as usize] = if there { (physical + within) << 12 | valid } else { 0 };
            }
        }
    }

    fn write_tlb(&mut self, index: usize) {
        let entry =
            Entry { mask: self.cop0[PAGE_MASK] & 0x01ff_e000, hi: self.cop0[ENTRY_HI], lo: [self.cop0[ENTRY_LO0], self.cop0[ENTRY_LO1]] };
        self.moved();
        let old = std::mem::replace(&mut self.tlb[index.min(47)], entry);
        self.map(old, false);
        // Another entry may have had a page the old one hid.
        for at in 0..self.tlb.len() {
            self.map(self.tlb[at], true);
        }
    }

    fn remap(&mut self) {
        self.moved();
        self.pages.fill(0);
        for at in 0..self.tlb.len() {
            self.map(self.tlb[at], true);
        }
    }

    /// Takes the exception `code` for the instruction at `current`.
    fn exception(&mut self, code: u32, vector: u32, current: u32, slot: bool) {
        if !matches!(code, INTERRUPT | SYSCALL) {
            if self.faults.len() == 16 {
                self.faults.pop_front();
            }
            self.faults.push_back((code, current, self.cop0[BAD_ADDRESS], self.r.map(|r| r as u32)));
        }
        let status = self.cop0[STATUS];
        self.cop0[CAUSE] = self.cop0[CAUSE] & !0x7c | code << 2;
        // Within an exception the address to go back to stays the first one's, and so does the
        // vector the TLB's misses share with the rest.
        let vector = if status & EXL != 0 && vector == 0 { 0x180 } else { vector };
        if status & EXL == 0 {
            self.cop0[EPC] = if slot { current.wrapping_sub(4) } else { current };
            self.cop0[CAUSE] = self.cop0[CAUSE] & !BD | if slot { BD } else { 0 };
        }
        self.cop0[STATUS] |= EXL;
        self.pc = if status & BEV != 0 { 0xbfc0_0200 } else { 0x8000_0000 } + vector;
        self.next = self.pc.wrapping_add(4);
        self.slot = false;
    }

    /// Lets `cycles` of the core's clock pass for its own counter.
    #[inline]
    pub fn count(&mut self, cycles: u32) {
        let before = self.cop0[COUNT];
        self.cop0[COUNT] = before.wrapping_add(cycles);
        if self.cop0[COMPARE].wrapping_sub(before).wrapping_sub(1) < cycles {
            self.cop0[CAUSE] |= TIMER;
        }
    }

    /// Runs one instruction, or takes the interrupt that is due.
    #[inline]
    /// Whether the processor is in a loop of nothing, which only an interrupt ends: a jump back over
    /// no more than a few empty instructions, its slot empty too.
    pub fn idles(&mut self, bus: &mut impl Bus) -> bool {
        const NEAR: u32 = 32;
        if self.slot {
            self.step(bus);
        }
        let mut at = self.pc;
        while self.peek(bus, at) == 0 {
            at = at.wrapping_add(4);
            if at.wrapping_sub(self.pc) > NEAR {
                return false;
            }
        }
        let word = self.peek(bus, at);
        let target = match word >> 16 {
            0x1000 => at.wrapping_add(4).wrapping_add((i32::from(word as u16 as i16) << 2).cast_unsigned()),
            _ if word >> 26 == 2 => at & 0xf000_0000 | (word & 0x3ff_ffff) << 2,
            _ => return false,
        };
        at = at.wrapping_add(4);
        target <= self.pc && self.pc - target <= NEAR && self.peek(bus, at) == 0 && {
            at = target;
            while at < self.pc && self.peek(bus, at) == 0 {
                at += 4;
            }
            at == self.pc
        }
    }

    /// Goes once round the loop the processor is in: the words of RAM it reads and what they were,
    /// when it does nothing else and has every register as before. It then goes on so until one of
    /// the words is another's to change, or an interrupt comes. Nothing when it is no such loop; what
    /// ran until that showed did run.
    pub(super) fn waits(&mut self, bus: &mut impl Bus) -> Option<Vec<(u32, u32)>> {
        const LONGEST: usize = 96;
        if !self.straight() || self.interrupted(bus) {
            return None;
        }
        let (start, mut before, mut seen) = (self.pc, self.r, Vec::new());
        for _ in 0..LONGEST {
            let word = self.peek(bus, self.pc);
            if let Some(size) = looks(word)? {
                let at = (self.r[(word >> 21 & 31) as usize] as u32).wrapping_add_signed(i32::from(word as u16 as i16));
                // RAM by its own address, past the caches, or as the kernel sees it.
                if !matches!(at >> 25, 0 | 0x10 | 0x40 | 0x50) || at % size != 0 {
                    return None;
                }
                let first = at & 0x01ff_fffc;
                seen.extend((0..size.div_ceil(4)).map(|n| (first + 4 * n, bus.read32(first + 4 * n))));
            }
            self.step(bus);
            if self.pc == start && self.straight() {
                if self.r == before {
                    return Some(seen);
                }
                before = self.r;
                seen.clear();
            }
        }
        None
    }

    fn peek(&self, bus: &mut impl Bus, at: u32) -> u32 {
        // Idle loops are in the memory every program sees at its own address.
        if at < 0x0200_0000 || at >> 29 == 4 { bus.read32(at & 0x1fff_ffff) } else { 1 }
    }

    /// Whether an interrupt is there to be taken.
    pub fn interrupted(&self, bus: &impl Bus) -> bool {
        let status = self.cop0[STATUS];
        status & (IE | EXL | ERL | EIE) == IE | EIE && (self.cop0[CAUSE] & !0xc00 | bus.lines()) & status & 0x8c00 != 0
    }

    pub fn step(&mut self, bus: &mut impl Bus) {
        let current = self.pc;
        let slot = std::mem::take(&mut self.slot);
        self.steps += 1;
        let status = self.cop0[STATUS];
        if status & (IE | EXL | ERL | EIE) == IE | EIE {
            let lines = self.cop0[CAUSE] & !0xc00 | bus.lines();
            self.cop0[CAUSE] = lines;
            if lines & status & 0x8c00 != 0 {
                self.exception(INTERRUPT, 0x200, current, slot);
                return;
            }
        }
        let run = self.address(current, 4, false).and_then(|at| {
            let word = bus.read32(at);
            self.pc = self.next;
            self.next = self.next.wrapping_add(4);
            self.run(bus, word, current)
        });
        match run {
            Ok(()) => {}
            Err(Fault::Code(code)) => self.exception(code, 0x180, current, slot),
            Err(Fault::Refill(code)) => self.exception(code, 0, current, slot),
            Err(Fault::Unusable(unit)) => {
                self.cop0[CAUSE] = self.cop0[CAUSE] & !0x3000_0000 | unit << 28;
                self.exception(UNUSABLE, 0x180, current, slot);
            }
        }
    }

    fn branch(&mut self, taken: bool, word: u32) {
        if taken {
            self.next = self.pc.wrapping_add((i32::from(word as u16 as i16) << 2).cast_unsigned());
        }
        self.slot = true;
    }

    /// A likely branch: its slot does not run when it is not taken.
    fn likely(&mut self, taken: bool, word: u32) {
        if taken {
            self.branch(true, word);
        } else {
            self.pc = self.next;
            self.next = self.next.wrapping_add(4);
        }
    }

    fn jump(&mut self, target: u32) {
        self.next = target;
        self.slot = true;
    }

    /// The product added to a pipeline's `HI` and `LO`, and to `rd`.
    fn multiply(&mut self, upper: bool, rd: usize, product: u64) {
        let (low, high) = wide(product as u32, (product >> 32) as u32);
        self.lo = with_half(self.lo, upper, low);
        self.hi = with_half(self.hi, upper, high);
        self.set(rd, low);
    }

    fn accumulated(&self, upper: bool) -> u64 {
        let shift = if upper { 64 } else { 0 };
        u64::from((self.lo >> shift) as u32) | u64::from((self.hi >> shift) as u32) << 32
    }

    fn quotient(&mut self, upper: bool, (quotient, remainder): (u32, u32)) {
        self.lo = with_half(self.lo, upper, sext32(quotient));
        self.hi = with_half(self.hi, upper, sext32(remainder));
    }

    #[allow(clippy::too_many_lines)]
    fn run(&mut self, bus: &mut impl Bus, word: u32, current: u32) -> Result<(), Fault> {
        let (rs, rt) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize);
        let (s, t) = (self.low(rs), self.low(rt));
        let simm = i64::from(word as u16 as i16).cast_unsigned();
        let uimm = u64::from(word as u16);
        let at = (s as u32).wrapping_add(simm as u32);
        let trap = |when: bool| if when { Err(Fault::Code(TRAP)) } else { Ok(()) };
        match word >> 26 {
            0 => return self.special(word, current),
            1 => match rt {
                0 => self.branch(s.cast_signed() < 0, word),
                1 => self.branch(s.cast_signed() >= 0, word),
                2 => self.likely(s.cast_signed() < 0, word),
                3 => self.likely(s.cast_signed() >= 0, word),
                8 => return trap(s.cast_signed() >= simm.cast_signed()),
                9 => return trap(s >= simm),
                10 => return trap(s.cast_signed() < simm.cast_signed()),
                11 => return trap(s < simm),
                12 => return trap(s == simm),
                14 => return trap(s != simm),
                16..=19 => {
                    let taken = (s.cast_signed() < 0) == (rt & 1 == 0);
                    self.set(31, sext32(self.next));
                    if rt & 2 == 0 { self.branch(taken, word) } else { self.likely(taken, word) }
                }
                24 => self.sa = ((s as u32 ^ word) & 15) * 8,
                25 => self.sa = ((s as u32 ^ word) & 7) * 16,
                _ => return Err(Fault::Code(RESERVED)),
            },
            op @ (2 | 3) => {
                if op == 3 {
                    self.set(31, sext32(self.next));
                }
                self.jump(self.pc & 0xf000_0000 | (word & 0x03ff_ffff) << 2);
            }
            4 => self.branch(s == t, word),
            5 => self.branch(s != t, word),
            6 => self.branch(s.cast_signed() <= 0, word),
            7 => self.branch(s.cast_signed() > 0, word),
            8 => {
                let sum = (s as i32).checked_add(simm as i32).ok_or(Fault::Code(OVERFLOW))?;
                self.set(rt, sext32(sum.cast_unsigned()));
            }
            9 => self.set(rt, sext32(at)),
            10 => self.set(rt, u64::from(s.cast_signed() < simm.cast_signed())),
            11 => self.set(rt, u64::from(s < simm)),
            12 => self.set(rt, s & uimm),
            13 => self.set(rt, s | uimm),
            14 => self.set(rt, s ^ uimm),
            15 => self.set(rt, sext32(word << 16)),
            16 => return self.system(bus, word),
            17 => return self.float(word),
            18 => return self.vector(bus, word),
            20 => self.likely(s == t, word),
            21 => self.likely(s != t, word),
            22 => self.likely(s.cast_signed() <= 0, word),
            23 => self.likely(s.cast_signed() > 0, word),
            24 => {
                let sum = s.cast_signed().checked_add(simm.cast_signed()).ok_or(Fault::Code(OVERFLOW))?;
                self.set(rt, sum.cast_unsigned());
            }
            25 => self.set(rt, s.wrapping_add(simm)),
            // The unaligned halves of a doubleword: the bytes from the address to the end of its
            // doubleword on one side, to the start on the other.
            26 => {
                let shift = 56 - 8 * (at & 7);
                let value = bus.read64(self.physical(at & !7, false)?);
                self.set(rt, value << shift | t & ((1 << shift) - 1));
            }
            27 => {
                let shift = 8 * (at & 7);
                let value = bus.read64(self.physical(at & !7, false)?);
                self.set(rt, value >> shift | t & !(u64::MAX >> shift));
            }
            28 => return self.multimedia(word),
            30 => {
                let value = bus.read128(self.physical(at & !15, false)?);
                self.set_wide(rt, value);
            }
            31 => {
                let to = self.physical(at & !15, true)?;
                bus.write128(to, self.r[rt]);
            }
            32 => {
                let value = bus.read8(self.physical(at, false)?);
                self.set(rt, i64::from(value.cast_signed()).cast_unsigned());
            }
            33 => {
                let value = bus.read16(self.address(at, 2, false)?);
                self.set(rt, i64::from(value.cast_signed()).cast_unsigned());
            }
            34 => {
                let shift = 24 - 8 * (at & 3);
                let value = bus.read32(self.physical(at & !3, false)?);
                self.set(rt, sext32(value << shift | t as u32 & ((1 << shift) - 1)));
            }
            35 => {
                let value = bus.read32(self.address(at, 4, false)?);
                self.set(rt, sext32(value));
            }
            36 => {
                let value = bus.read8(self.physical(at, false)?);
                self.set(rt, u64::from(value));
            }
            37 => {
                let value = bus.read16(self.address(at, 2, false)?);
                self.set(rt, u64::from(value));
            }
            38 => {
                let shift = 8 * (at & 3);
                let value = bus.read32(self.physical(at & !3, false)?);
                // Only the whole word reaches the register's upper half.
                let low = value >> shift | t as u32 & !(u32::MAX >> shift);
                self.set(rt, if shift == 0 { sext32(low) } else { t & 0xffff_ffff_0000_0000 | u64::from(low) });
            }
            39 => {
                let value = bus.read32(self.address(at, 4, false)?);
                self.set(rt, u64::from(value));
            }
            40 => bus.write8(self.physical(at, true)?, t as u8),
            41 => bus.write16(self.address(at, 2, true)?, t as u16),
            42 => {
                let to = self.physical(at & !3, true)?;
                let shift = 24 - 8 * (at & 3);
                let old = bus.read32(to);
                bus.write32(to, t as u32 >> shift | old & !(u32::MAX >> shift));
            }
            43 => bus.write32(self.address(at, 4, true)?, t as u32),
            44 => {
                let to = self.physical(at & !7, true)?;
                let shift = 56 - 8 * (at & 7);
                let old = bus.read64(to);
                bus.write64(to, t >> shift | old & !(u64::MAX >> shift));
            }
            45 => {
                let to = self.physical(at & !7, true)?;
                let shift = 8 * (at & 7);
                let old = bus.read64(to);
                bus.write64(to, t << shift | old & ((1 << shift) - 1));
            }
            46 => {
                let to = self.physical(at & !3, true)?;
                let shift = 8 * (at & 3);
                let old = bus.read32(to);
                bus.write32(to, (t as u32) << shift | old & ((1 << shift) - 1));
            }
            // The caches are not here: every access is the memory's.
            47 | 51 => {}
            49 => {
                self.unit(1)?;
                self.f[rt] = bus.read32(self.address(at, 4, false)?);
            }
            54 => {
                self.unit(2)?;
                let value = bus.read128(self.physical(at & !15, false)?);
                bus.vu0().set_vf(rt, value);
            }
            55 => {
                let value = bus.read64(self.address(at, 8, false)?);
                self.set(rt, value);
            }
            57 => {
                self.unit(1)?;
                bus.write32(self.address(at, 4, true)?, self.f[rt]);
            }
            62 => {
                self.unit(2)?;
                let to = self.physical(at & !15, true)?;
                let value = bus.vu0().vf(rt);
                bus.write128(to, value);
            }
            63 => bus.write64(self.address(at, 8, true)?, t),
            _ => return Err(Fault::Code(RESERVED)),
        }
        Ok(())
    }

    fn unit(&self, unit: u32) -> Result<(), Fault> {
        if self.cop0[STATUS] & (1 << (28 + unit)) == 0 { Err(Fault::Unusable(unit)) } else { Ok(()) }
    }

    fn special(&mut self, word: u32, _current: u32) -> Result<(), Fault> {
        let (rs, rt, rd, shift) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize, word >> 6 & 31);
        let (s, t) = (self.low(rs), self.low(rt));
        let trap = |when: bool| if when { Err(Fault::Code(TRAP)) } else { Ok(()) };
        let value = match word & 63 {
            0 => sext32((t as u32) << shift),
            2 => sext32(t as u32 >> shift),
            3 => sext32((t as i32 >> shift).cast_unsigned()),
            4 => sext32((t as u32) << (s & 31)),
            6 => sext32(t as u32 >> (s & 31)),
            7 => sext32((t as i32 >> (s & 31)).cast_unsigned()),
            8 => {
                self.jump(s as u32);
                return Ok(());
            }
            9 => {
                let link = sext32(self.next);
                self.jump(s as u32);
                link
            }
            10 if t == 0 => s,
            11 if t != 0 => s,
            10 | 11 | 15 => return Ok(()),
            12 => return Err(Fault::Code(SYSCALL)),
            13 => return Err(Fault::Code(BREAK)),
            16 => self.hi as u64,
            17 => {
                self.hi = with_half(self.hi, false, s);
                return Ok(());
            }
            18 => self.lo as u64,
            19 => {
                self.lo = with_half(self.lo, false, s);
                return Ok(());
            }
            20 => t << (s & 63),
            22 => t >> (s & 63),
            23 => (t.cast_signed() >> (s & 63)).cast_unsigned(),
            24 => {
                self.multiply(false, rd, (i64::from(s as i32) * i64::from(t as i32)).cast_unsigned());
                return Ok(());
            }
            25 => {
                self.multiply(false, rd, u64::from(s as u32) * u64::from(t as u32));
                return Ok(());
            }
            26 => {
                self.quotient(false, divide(s as u32, t as u32));
                return Ok(());
            }
            27 => {
                self.quotient(false, divide_unsigned(s as u32, t as u32));
                return Ok(());
            }
            32 => sext32((s as i32).checked_add(t as i32).ok_or(Fault::Code(OVERFLOW))?.cast_unsigned()),
            33 => sext32((s as u32).wrapping_add(t as u32)),
            34 => sext32((s as i32).checked_sub(t as i32).ok_or(Fault::Code(OVERFLOW))?.cast_unsigned()),
            35 => sext32((s as u32).wrapping_sub(t as u32)),
            36 => s & t,
            37 => s | t,
            38 => s ^ t,
            39 => !(s | t),
            40 => u64::from(self.sa),
            41 => {
                self.sa = s as u32 & 0x7f;
                return Ok(());
            }
            42 => u64::from(s.cast_signed() < t.cast_signed()),
            43 => u64::from(s < t),
            44 => s.cast_signed().checked_add(t.cast_signed()).ok_or(Fault::Code(OVERFLOW))?.cast_unsigned(),
            45 => s.wrapping_add(t),
            46 => s.cast_signed().checked_sub(t.cast_signed()).ok_or(Fault::Code(OVERFLOW))?.cast_unsigned(),
            47 => s.wrapping_sub(t),
            48 => return trap(s.cast_signed() >= t.cast_signed()),
            49 => return trap(s >= t),
            50 => return trap(s.cast_signed() < t.cast_signed()),
            51 => return trap(s < t),
            52 => return trap(s == t),
            54 => return trap(s != t),
            56 => t << shift,
            58 => t >> shift,
            59 => (t.cast_signed() >> shift).cast_unsigned(),
            60 => t << (shift + 32),
            62 => t >> (shift + 32),
            63 => (t.cast_signed() >> (shift + 32)).cast_unsigned(),
            _ => return Err(Fault::Code(RESERVED)),
        };
        self.set(rd, value);
        Ok(())
    }

    /// Runs `word` if it only moves a register of coprocessor 0 that nothing else changes, the most
    /// of what a kernel does there, without the look around an instruction.
    pub(super) fn control_step(&mut self, word: u32) -> bool {
        let (rs, rt, rd) = (word >> 21 & 31, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize);
        if word >> 26 != 16 || !matches!(rd, STATUS | EPC | ERROR_EPC) || !self.kernel() {
            return false;
        }
        match rs {
            0 => self.set(rt, sext32(self.cop0[rd])),
            4 => {
                let value = self.low(rt) as u32;
                // The mapping changes with this bit.
                if rd == STATUS && (self.cop0[STATUS] ^ value) & ERL != 0 {
                    return false;
                }
                self.cop0[rd] = value;
            }
            _ => return false,
        }
        true
    }

    /// Coprocessor 0.
    fn system(&mut self, bus: &mut impl Bus, word: u32) -> Result<(), Fault> {
        let (rs, rt, rd) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize);
        if !self.kernel() {
            self.unit(0)?;
        }
        match rs {
            0 => {
                let value = match rd {
                    // The performance counters and the breakpoints read as off.
                    24 | 25 => 0,
                    CAUSE => self.cop0[CAUSE] & !0xc00 | bus.lines(),
                    _ => self.cop0[rd],
                };
                self.set(rt, sext32(value));
            }
            4 => {
                let value = self.low(rt) as u32;
                match rd {
                    COMPARE => {
                        self.cop0[COMPARE] = value;
                        self.cop0[CAUSE] &= !TIMER;
                    }
                    // Of the cause a program writes nothing but what the console leaves it: none.
                    CAUSE | RANDOM | PRID | BAD_ADDRESS => {}
                    WIRED => {
                        self.cop0[WIRED] = value & 63;
                        self.cop0[RANDOM] = 47;
                    }
                    CONFIG => self.cop0[CONFIG] = self.cop0[CONFIG] & !0x0007_3007 | value & 0x0007_3007,
                    ENTRY_HI => {
                        let other = (self.cop0[ENTRY_HI] ^ value) & 0xff != 0;
                        self.cop0[ENTRY_HI] = value & 0xffff_e0ff;
                        if other && self.tlb.iter().any(|entry| !entry.global()) {
                            self.remap();
                        }
                    }
                    STATUS => {
                        if (self.cop0[STATUS] ^ value) & ERL != 0 {
                            self.moved();
                        }
                        self.cop0[STATUS] = value;
                    }
                    _ => self.cop0[rd] = value,
                }
            }
            8 => {
                let taken = bus.dma_done() == (rt & 1 == 1);
                if rt & 2 == 0 { self.branch(taken, word) } else { self.likely(taken, word) }
            }
            16 => match word & 63 {
                1 => {
                    let entry = self.tlb[(self.cop0[INDEX] as usize).min(47)];
                    self.cop0[PAGE_MASK] = entry.mask;
                    self.cop0[ENTRY_HI] = entry.hi;
                    self.cop0[ENTRY_LO0] = entry.lo[0];
                    self.cop0[ENTRY_LO1] = entry.lo[1];
                }
                2 => self.write_tlb(self.cop0[INDEX] as usize & 63),
                6 => {
                    let index = self.cop0[RANDOM];
                    self.cop0[RANDOM] = if index <= self.cop0[WIRED] { 47 } else { index - 1 };
                    self.write_tlb(index as usize);
                }
                8 => {
                    let hi = self.cop0[ENTRY_HI];
                    let found = self.tlb.iter().position(|entry| {
                        let mask = !(entry.mask | 0x1fff);
                        entry.hi & mask == hi & mask && (entry.global() || entry.hi & 0xff == hi & 0xff)
                    });
                    self.cop0[INDEX] = found.map_or(1 << 31, |at| at as u32);
                }
                24 => {
                    let error = self.cop0[STATUS] & ERL != 0;
                    self.pc = self.cop0[if error { ERROR_EPC } else { EPC }];
                    self.next = self.pc.wrapping_add(4);
                    self.cop0[STATUS] &= if error { !ERL } else { !EXL };
                    if error {
                        self.moved();
                    }
                }
                // `ei` and `di`, for the kernel or where the status register lets a program.
                op @ (56 | 57) => {
                    if self.cop0[STATUS] & EDI != 0 || self.kernel() {
                        if op == 56 { self.cop0[STATUS] |= EIE } else { self.cop0[STATUS] &= !EIE }
                    }
                }
                _ => return Err(Fault::Code(RESERVED)),
            },
            _ => return Err(Fault::Code(RESERVED)),
        }
        Ok(())
    }

    /// Coprocessor 1: the single-precision unit.
    fn float(&mut self, word: u32) -> Result<(), Fault> {
        /// The flags an operation sets afresh: overflow, underflow, division by zero, invalid.
        const O: u32 = 1 << 15;
        const U: u32 = 1 << 14;
        const D: u32 = 1 << 16;
        const I: u32 = 1 << 17;
        self.unit(1)?;
        let (rt, fs, fd) = ((word >> 16 & 31) as usize, (word >> 11 & 31) as usize, (word >> 6 & 31) as usize);
        match word >> 21 & 31 {
            0 => self.set(rt, sext32(self.f[fs])),
            2 => {
                let value = if fs == 31 {
                    self.fcr31 | u32::from(self.condition) << 23
                } else if fs == 0 {
                    0x2e30
                } else {
                    0
                };
                self.set(rt, sext32(value));
            }
            4 => self.f[fs] = self.low(rt) as u32,
            6 if fs == 31 => {
                let value = self.low(rt) as u32;
                self.fcr31 = value & 0x0003_c078 | 0x0100_0001;
                self.condition = (value >> 23 & 1) as u8;
            }
            6 => {}
            8 => {
                let taken = (self.condition != 0) == (rt & 1 == 1);
                if rt & 2 == 0 { self.branch(taken, word) } else { self.likely(taken, word) }
            }
            20 if word & 63 == 32 => self.f[fd] = float::from_int(self.f[fs], 0),
            16 => {
                let (a, b) = (self.f[fs], self.f[rt]);
                // The sticky flags are three bits below... each at its own place.
                let flags = |this: &mut Self, result: float::Result| {
                    this.fcr31 &= !(O | U);
                    if result.overflow {
                        this.fcr31 |= O | 1 << 4;
                    }
                    if result.underflow {
                        this.fcr31 |= U | 1 << 3;
                    }
                    result.value
                };
                match word & 63 {
                    0 => self.f[fd] = flags(self, float::add(a, b)),
                    1 => self.f[fd] = flags(self, float::sub(a, b)),
                    2 => self.f[fd] = flags(self, float::mul(a, b)),
                    3 => {
                        self.fcr31 &= !(D | I);
                        if float::zero(b) {
                            self.fcr31 |= if float::zero(a) { I | 1 << 6 } else { D | 1 << 5 };
                        }
                        self.f[fd] = float::div(a, b);
                    }
                    4 | 22 => {
                        self.fcr31 &= !(D | I);
                        if b >> 31 != 0 && !float::zero(b) {
                            self.fcr31 |= I | 1 << 6;
                        }
                        if word & 63 == 4 {
                            self.f[fd] = float::sqrt(b);
                        } else {
                            if float::zero(b) {
                                self.fcr31 |= D | 1 << 5;
                            }
                            self.f[fd] = float::rsqrt(a, b);
                        }
                    }
                    5 => {
                        self.fcr31 &= !(O | U);
                        self.f[fd] = a & 0x7fff_ffff;
                    }
                    6 => self.f[fd] = a,
                    7 => {
                        self.fcr31 &= !(O | U);
                        self.f[fd] = a ^ 0x8000_0000;
                    }
                    24 => self.acc = flags(self, float::add(a, b)),
                    25 => self.acc = flags(self, float::sub(a, b)),
                    26 => self.acc = flags(self, float::mul(a, b)),
                    op @ (28..=31) => {
                        let product = float::mul(a, b).value;
                        let sum = if op & 1 == 0 { float::add(self.acc, product) } else { float::sub(self.acc, product) };
                        let value = flags(self, sum);
                        if op < 30 { self.f[fd] = value } else { self.acc = value }
                    }
                    36 => self.f[fd] = float::to_int(a, 0),
                    40 => self.f[fd] = float::max(a, b),
                    41 => self.f[fd] = float::min(a, b),
                    op @ (48 | 50 | 52 | 54) => {
                        let (a, b) = (float::ordered(a), float::ordered(b));
                        let holds = op & 2 != 0 && a == b || op & 4 != 0 && a < b;
                        self.condition = u8::from(holds);
                    }
                    _ => return Err(Fault::Code(RESERVED)),
                }
            }
            _ => return Err(Fault::Code(RESERVED)),
        }
        Ok(())
    }

    /// Coprocessor 2: VU0, its registers moved and its instructions run in the program's stream.
    fn vector(&mut self, bus: &mut impl Bus, word: u32) -> Result<(), Fault> {
        self.unit(2)?;
        let (rt, rd) = ((word >> 16 & 31) as usize, (word >> 11 & 31) as usize);
        match word >> 21 & 31 {
            1 => {
                let value = bus.vu0().vf(rd);
                self.set_wide(rt, value);
            }
            2 => {
                let value = bus.vu0().control(rd);
                self.set(rt, sext32(value));
            }
            5 => bus.vu0().set_vf(rd, self.r[rt]),
            6 => bus.vu0().set_control(rd, self.low(rt) as u32),
            // The condition is whether VU0 runs; a program of it has ended by then.
            8 => {
                let taken = rt & 1 == 0;
                if rt & 2 == 0 { self.branch(taken, word) } else { self.likely(taken, word) }
            }
            16..=31 => bus.vu0().macro_mode(word),
            _ => return Err(Fault::Code(RESERVED)),
        }
        Ok(())
    }

    /// Runs `word` where it is one of the vector unit's that does its work here and now, with no
    /// exception: whether it did.
    pub(super) fn vector_step(&mut self, bus: &mut impl Bus, word: u32) -> bool {
        let (op, rt) = (word >> 26, (word >> 16 & 31) as usize);
        if !matches!(op, 18 | 54 | 62) || self.unit(2).is_err() {
            return false;
        }
        if op == 18 {
            return word >> 21 & 31 != 8 && self.vector(bus, word).is_ok();
        }
        let at = (self.low(word as usize >> 21 & 31) as u32).wrapping_add_signed(i32::from(word as u16 as i16));
        let Some(place) = self.reach(at, 16, op == 62) else { return false };
        if op == 54 {
            let value = bus.read128(place);
            bus.vu0().set_vf(rt, value);
        } else {
            let value = bus.vu0().vf(rt);
            bus.write128(place, value);
        }
        true
    }

    /// The multimedia instructions, and the second pipeline's multiplications.
    #[allow(clippy::too_many_lines)]
    fn multimedia(&mut self, word: u32) -> Result<(), Fault> {
        let (rs, rt, rd, shift) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize, word >> 6 & 31);
        let (s, t) = (self.r[rs], self.r[rt]);
        let clamp = |width: usize| {
            let top = 1i64 << (width - 1);
            move |value: i64| value.clamp(-top, top - 1)
        };
        let unsigned = |a: u32, b: u32| (i64::from(a), i64::from(b));
        let value = match (word & 63, shift) {
            (op @ (0 | 1 | 32 | 33), _) => {
                let upper = op & 32 != 0;
                let (a, b) = (s as u32, t as u32);
                let product = if op & 1 == 0 {
                    (i64::from(a.cast_signed()) * i64::from(b.cast_signed())).cast_unsigned()
                } else {
                    u64::from(a) * u64::from(b)
                };
                let sum = self.accumulated(upper).wrapping_add(product);
                self.multiply(upper, rd, sum);
                return Ok(());
            }
            (4, _) => {
                let count = |v: u32| (v ^ (v.cast_signed() >> 31).cast_unsigned()).leading_zeros() - 1;
                self.set(rd, u64::from(count(s as u32)) | u64::from(count((s >> 32) as u32)) << 32);
                return Ok(());
            }
            (16, _) => {
                self.set(rd, (self.hi >> 64) as u64);
                return Ok(());
            }
            (17, _) => {
                self.hi = with_half(self.hi, true, s as u64);
                return Ok(());
            }
            (18, _) => {
                self.set(rd, (self.lo >> 64) as u64);
                return Ok(());
            }
            (19, _) => {
                self.lo = with_half(self.lo, true, s as u64);
                return Ok(());
            }
            (24, _) => {
                self.multiply(true, rd, (i64::from(s as i32) * i64::from(t as i32)).cast_unsigned());
                return Ok(());
            }
            (25, _) => {
                self.multiply(true, rd, u64::from(s as u32) * u64::from(t as u32));
                return Ok(());
            }
            (26, _) => {
                self.quotient(true, divide(s as u32, t as u32));
                return Ok(());
            }
            (27, _) => {
                self.quotient(true, divide_unsigned(s as u32, t as u32));
                return Ok(());
            }
            (48, _) => self.move_from_hi_lo(shift),
            (49, 0) => {
                let keep = 0xffff_ffff_0000_0000_ffff_ffff_0000_0000u128;
                self.lo = self.lo & keep | words(s, [0, 0, 2, 2]) & !keep;
                self.hi = self.hi & keep | words(s, [1, 1, 3, 3]) & !keep;
                return Ok(());
            }
            (52, _) => lanes(t, 0, 16, |v, _| i64::from(v << (shift & 15))),
            (54, _) => lanes(t, 0, 16, |v, _| i64::from(v >> (shift & 15))),
            (55, _) => signed_lanes(t, 0, 16, |v, _| v >> (shift & 15)),
            (60, _) => lanes(t, 0, 32, |v, _| i64::from(v << shift)),
            (62, _) => lanes(t, 0, 32, |v, _| i64::from(v >> shift)),
            (63, _) => signed_lanes(t, 0, 32, |v, _| v >> shift),
            // The first group: the signed lanes.
            (8, 0) => lanes(s, t, 32, |a, b| i64::from(a.wrapping_add(b))),
            (8, 1) => lanes(s, t, 32, |a, b| i64::from(a.wrapping_sub(b))),
            (8, 4) => signed_lanes(s, t, 16, |a, b| a + b),
            (8, 5) => signed_lanes(s, t, 16, |a, b| a - b),
            (8, 8) => signed_lanes(s, t, 8, |a, b| a + b),
            (8, 9) => signed_lanes(s, t, 8, |a, b| a - b),
            (8, 2 | 6 | 10) => signed_lanes(s, t, 32 >> (shift / 4), |a, b| -i64::from(a > b)),
            (8, 3 | 7) => signed_lanes(s, t, 32 >> (shift / 4), i64::max),
            (8, 16 | 20 | 24) => {
                let width = 32 >> ((shift - 16) / 4);
                signed_lanes(s, t, width, |a, b| clamp(width)(a + b))
            }
            (8, 17 | 21 | 25) => {
                let width = 32 >> ((shift - 16) / 4);
                signed_lanes(s, t, width, |a, b| clamp(width)(a - b))
            }
            (8, 18 | 22 | 26) => interleave(s, t, 32 >> ((shift - 16) / 4), false),
            (8, 19 | 23 | 27) => pack(s, t, 32 >> ((shift - 16) / 4)),
            (8, 30) => {
                lanes(t, 0, 32, |v, _| i64::from((v & 0x1f) << 3 | (v >> 5 & 0x1f) << 11 | (v >> 10 & 0x1f) << 19 | (v >> 15 & 1) << 31))
            }
            (8, 31) => lanes(t, 0, 32, |v, _| i64::from(v >> 3 & 0x1f | (v >> 11 & 0x1f) << 5 | (v >> 19 & 0x1f) << 10 | (v >> 31) << 15)),
            // The second: the unsigned ones, the comparisons for equality, the upper halves.
            (40, 1 | 5) => {
                let width = 32 >> (shift / 4);
                signed_lanes(t, 0, width, |v, _| clamp(width)(v.abs()))
            }
            (40, 2 | 6 | 10) => lanes(s, t, 32 >> (shift / 4), |a, b| -i64::from(a == b)),
            (40, 3 | 7) => signed_lanes(s, t, 32 >> (shift / 4), i64::min),
            (40, 4) => {
                let (sum, difference) = (signed_lanes(s, t, 16, |a, b| a + b), signed_lanes(s, t, 16, |a, b| a - b));
                with_half(difference, true, (sum >> 64) as u64)
            }
            (40, 16 | 20 | 24) => {
                let width = 32 >> ((shift - 16) / 4);
                lanes(s, t, width, |a, b| {
                    let (a, b) = unsigned(a, b);
                    (a + b).min((1 << width) - 1)
                })
            }
            (40, 17 | 21 | 25) => lanes(s, t, 32 >> ((shift - 16) / 4), |a, b| {
                let (a, b) = unsigned(a, b);
                (a - b).max(0)
            }),
            (40, 18 | 22 | 26) => interleave(s, t, 32 >> ((shift - 16) / 4), true),
            (40, 27) => {
                let by = self.sa & 0x7f;
                if by == 0 { t } else { t >> by | s << (128 - by) }
            }
            // The third and the fourth: the products, and the moves.
            (9 | 41, 0 | 4 | 12) if (word & 63, shift) != (41, 4) => return self.products(word & 63 == 41, shift, s, t, rd),
            (9, 2) => self.shifted(s, t, |v, by| v << by),
            (9, 3) => self.shifted(s, t, |v, by| v >> by),
            (41, 3) => self.shifted(s, t, |v, by| (v.cast_signed() >> by).cast_unsigned()),
            (9, 8) => self.hi,
            (9, 9) => self.lo,
            (41, 8) => {
                self.hi = s;
                return Ok(());
            }
            (41, 9) => {
                self.lo = s;
                return Ok(());
            }
            (9, 10) => {
                (0..4).fold(0, |out, n| out | u128::from(bits(t, n, 16)) << (32 * n) | u128::from(bits(s, 4 + n, 16)) << (32 * n + 16))
            }
            (41, 10) => {
                (0..4).fold(0, |out, n| out | u128::from(bits(t, 2 * n, 16)) << (32 * n) | u128::from(bits(s, 2 * n, 16)) << (32 * n + 16))
            }
            (9 | 41, 13) => {
                for upper in [false, true] {
                    let lane = if upper { 2 } else { 0 };
                    let (n, d) = (bits(s, lane, 32), bits(t, lane, 32));
                    self.quotient(upper, if word & 63 == 9 { divide(n, d) } else { divide_unsigned(n, d) });
                }
                return Ok(());
            }
            (9, 14) => t & u128::from(u64::MAX) | s << 64,
            (41, 14) => s >> 64 | t & !u128::from(u64::MAX),
            (9, 16 | 17 | 20 | 21 | 28) => return self.half_products(shift, s, t, rd),
            (9, 18) => s & t,
            (9, 19) => s ^ t,
            (41, 18) => s | t,
            (41, 19) => !(s | t),
            (9, 26) => halves(t, [2, 1, 0, 3, 6, 5, 4, 7]),
            (9, 27) => halves(t, [3, 2, 1, 0, 7, 6, 5, 4]),
            (9, 29) => {
                let d = signed(t as u32 & 0xffff, 16) as i32;
                let (mut lo, mut hi) = (0, 0);
                for lane in 0..4 {
                    let n = bits(s, lane, 32);
                    let (quotient, remainder) = divide(n, d.cast_unsigned());
                    lo |= u128::from(quotient) << (32 * lane);
                    hi |= u128::from((remainder as u16 as i16 as i32).cast_unsigned()) << (32 * lane);
                }
                (self.lo, self.hi) = (lo, hi);
                return Ok(());
            }
            (9, 30) => words(t, [2, 1, 0, 3]),
            (9, 31) => words(t, [1, 2, 0, 3]),
            (41, 26) => halves(t, [0, 2, 1, 3, 4, 6, 5, 7]),
            (41, 27) => halves(t, [0, 0, 0, 0, 4, 4, 4, 4]),
            (41, 30) => words(t, [0, 2, 1, 3]),
            _ => return Err(Fault::Code(RESERVED)),
        };
        self.set_wide(rd, value);
        Ok(())
    }

    /// `psllvw` and its like: the even words of `t`, each by its word of `s`, sign-extended.
    #[allow(clippy::unused_self)]
    fn shifted(&self, s: u128, t: u128, with: impl Fn(u32, u32) -> u32) -> u128 {
        let one = |lane: usize| u128::from(sext32(with(bits(t, lane, 32), bits(s, lane, 32) & 31)));
        one(0) | one(2) << 64
    }

    /// `pmfhl`, in its five forms.
    fn move_from_hi_lo(&self, form: u32) -> u128 {
        let (hi, lo) = (self.hi, self.lo);
        match form {
            0 => (0..2)
                .fold(0, |out, n| out | u128::from(bits(lo, 2 * n, 32)) << (64 * n) | u128::from(bits(hi, 2 * n, 32)) << (64 * n + 32)),
            1 => (0..2).fold(0, |out, n| {
                out | u128::from(bits(lo, 2 * n + 1, 32)) << (64 * n) | u128::from(bits(hi, 2 * n + 1, 32)) << (64 * n + 32)
            }),
            2 => (0..2).fold(0, |out, n| {
                let whole = (u64::from(bits(hi, 2 * n, 32)) << 32 | u64::from(bits(lo, 2 * n, 32))).cast_signed();
                let clamped = whole.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                out | u128::from(clamped.cast_unsigned()) << (64 * n)
            }),
            3 => {
                let (l, h) = (halves(lo, [0, 2, 4, 6, 0, 0, 0, 0]), halves(hi, [0, 2, 4, 6, 0, 0, 0, 0]));
                let half = |v: u128, n: usize| u128::from((v >> (32 * n)) as u32);
                half(l, 0) | half(h, 0) << 32 | half(l, 1) << 64 | half(h, 1) << 96
            }
            _ => {
                let one = |v: u128, n: usize| signed(bits(v, n, 32), 32).clamp(-0x8000, 0x7fff) as u16;
                [one(lo, 0), one(lo, 1), one(hi, 0), one(hi, 1), one(lo, 2), one(lo, 3), one(hi, 2), one(hi, 3)]
                    .into_iter()
                    .enumerate()
                    .fold(0, |out, (n, v)| out | u128::from(v) << (16 * n))
            }
        }
    }

    /// The products of the even words: `pmultw`, `pmaddw`, `pmsubw` and the unsigned two.
    fn products(&mut self, unsigned: bool, form: u32, s: u128, t: u128, rd: usize) -> Result<(), Fault> {
        let mut out = 0;
        for upper in [false, true] {
            let lane = if upper { 2 } else { 0 };
            let (a, b) = (bits(s, lane, 32), bits(t, lane, 32));
            let product = if unsigned {
                u64::from(a) * u64::from(b)
            } else {
                (i64::from(a.cast_signed()) * i64::from(b.cast_signed())).cast_unsigned()
            };
            let value = match form {
                0 => self.accumulated(upper).wrapping_add(product),
                4 => self.accumulated(upper).wrapping_sub(product),
                _ => product,
            };
            self.lo = with_half(self.lo, upper, sext32(value as u32));
            self.hi = with_half(self.hi, upper, sext32((value >> 32) as u32));
            out = with_half(out, upper, value);
        }
        self.set_wide(rd, out);
        Ok(())
    }

    /// The products of the halfwords: `pmulth`, `pmaddh`, `pmsubh`, `phmadh` and `phmsbh`.
    fn half_products(&mut self, form: u32, s: u128, t: u128, rd: usize) -> Result<(), Fault> {
        let product = |n: usize| (signed(bits(s, n, 16), 16) * signed(bits(t, n, 16), 16)) as i32;
        // The words go to `LO` and `HI` by pairs: 0, 1 and 4, 5 to the first.
        let place = |n: usize| (n & 2 != 0, (n & 1) + (n >> 2) * 2);
        let (mut lo, mut hi) = (0u128, 0u128);
        for n in 0..8 {
            let (high, lane) = place(n);
            let held = bits(if high { self.hi } else { self.lo }, lane, 32).cast_signed();
            let value = match form {
                16 => held.wrapping_add(product(n)),
                20 => held.wrapping_sub(product(n)),
                28 => product(n),
                17 if n & 1 == 0 => product(n + 1).wrapping_add(product(n)),
                21 if n & 1 == 0 => product(n + 1).wrapping_sub(product(n)),
                // The odd words keep what the sum was made from.
                17 => product(n),
                _ => !product(n),
            };
            *(if high { &mut hi } else { &mut lo }) |= u128::from(value.cast_unsigned()) << (32 * lane);
        }
        (self.lo, self.hi) = (lo, hi);
        let word = |v: u128, n: usize| u128::from(bits(v, n, 32));
        self.set_wide(rd, word(lo, 0) | word(hi, 0) << 32 | word(lo, 2) << 64 | word(hi, 2) << 96);
        Ok(())
    }
}
