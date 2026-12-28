//! The I/O processor's core: an R3000 beside the Emotion Engine, which runs the drivers of the
//! console's disc, pads, cards and sound from memory of its own.
//!
//! It starts at the same reset vector of the same ROM; the code there reads the processor's
//! revision and goes its own way.

use super::native::{Link, Offsets, Processor};

/// What the core reaches, by physical address. An access is aligned to its size.
pub trait Bus {
    fn load(&mut self, at: u32, size: u32) -> u32;
    fn store(&mut self, at: u32, size: u32, value: u32);
    /// Whether the interrupt controller asks for an interrupt.
    fn line(&self) -> bool;
}

const BAD_ADDRESS: usize = 8;
const STATUS: usize = 12;
const CAUSE: usize = 13;
const EPC: usize = 14;
const PRID: usize = 15;

/// The status register's bits: the data cache cut off from memory, the vectors in the ROM.
const ISOLATED: u32 = 1 << 16;
const BEV: u32 = 1 << 22;

const INTERRUPT: u32 = 0;
const ADDRESS_LOAD: u32 = 4;
const ADDRESS_STORE: u32 = 5;
const SYSCALL: u32 = 8;
const BREAK: u32 = 9;
const RESERVED: u32 = 10;
const OVERFLOW: u32 = 12;

pub struct Iop {
    pub r: [u32; 32],
    pub hi: u32,
    pub lo: u32,
    pub pc: u32,
    pub next: u32,
    slot: bool,
    /// The register the last load fills, and its value: the instruction after it sees the old.
    loaded: (usize, u32),
    pub cop0: [u32; 32],
    pub steps: u64,
    /// What compiled code goes by.
    pub link: Link,
}

impl Default for Iop {
    fn default() -> Self {
        Self::new()
    }
}

impl Iop {
    pub fn new() -> Self {
        let mut cop0 = [0; 32];
        cop0[STATUS] = BEV;
        cop0[PRID] = 0x1f;
        Self {
            r: [0; 32],
            hi: 0,
            lo: 0,
            pc: 0xbfc0_0000,
            next: 0xbfc0_0004,
            slot: false,
            loaded: (0, 0),
            cop0,
            steps: 0,
            link: Link::new(Processor::Io),
        }
    }

    pub const OFFSETS: Offsets = {
        use std::mem::offset_of;
        let link = offset_of!(Self, link);
        let general = offset_of!(Self, r);
        Offsets {
            of: Processor::Io,
            general,
            hi: offset_of!(Self, hi),
            lo: offset_of!(Self, lo),
            // It has no float unit: no code of its reaches one.
            float: general,
            accumulator: general,
            control: general,
            condition: general,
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

    /// Goes on at `address`, which is no branch's slot, with the last load done.
    pub(super) fn stand(&mut self, address: u32) {
        let (n, value) = std::mem::take(&mut self.loaded);
        self.set(n, value);
        self.pc = address;
        self.next = address.wrapping_add(4);
        self.slot = false;
    }

    /// Whether compiled code may run: the next instruction is no branch's slot and does not come
    /// right after a load, and stores reach the memory.
    pub(super) fn ready(&self) -> bool {
        !self.slot && self.next == self.pc.wrapping_add(4) && self.loaded.0 == 0 && self.cop0[STATUS] & ISOLATED == 0
    }

    fn set(&mut self, n: usize, value: u32) {
        if n != 0 {
            self.r[n] = value;
        }
    }

    fn exception(&mut self, code: u32, current: u32, slot: bool) {
        self.cop0[EPC] = if slot { current.wrapping_sub(4) } else { current };
        self.cop0[CAUSE] = self.cop0[CAUSE] & 0xff00 | code << 2 | u32::from(slot) << 31;
        let status = self.cop0[STATUS];
        self.cop0[STATUS] = status & !0x3f | (status << 2) & 0x3f;
        self.pc = if status & BEV != 0 { 0xbfc0_0180 } else { 0x8000_0080 };
        self.next = self.pc.wrapping_add(4);
        self.slot = false;
    }

    /// Whether the processor is in a loop of nothing, which only an interrupt ends: a jump back over
    /// no more than a few empty instructions, its slot empty too.
    pub fn idles(&mut self, bus: &mut impl Bus) -> bool {
        const NEAR: u32 = 32;
        if self.slot {
            self.step(bus);
        }
        let mut at = self.pc;
        while bus.load(at & 0x1fff_ffff, 4) == 0 {
            at = at.wrapping_add(4);
            if at.wrapping_sub(self.pc) > NEAR {
                return false;
            }
        }
        let word = bus.load(at & 0x1fff_ffff, 4);
        let target = match word >> 16 {
            0x1000 => at.wrapping_add(4).wrapping_add((i32::from(word as u16 as i16) << 2).cast_unsigned()),
            _ if word >> 26 == 2 => at & 0xf000_0000 | (word & 0x3ff_ffff) << 2,
            _ => return false,
        };
        at = at.wrapping_add(4);
        target <= self.pc && self.pc - target <= NEAR && bus.load(at & 0x1fff_ffff, 4) == 0 && {
            at = target;
            while at < self.pc && bus.load(at & 0x1fff_ffff, 4) == 0 {
                at += 4;
            }
            at == self.pc
        }
    }

    /// Whether an interrupt is there to be taken.
    pub fn interrupted(&self, bus: &impl Bus) -> bool {
        let cause = self.cop0[CAUSE] & !0x400 | u32::from(bus.line()) << 10;
        self.cop0[STATUS] & 1 != 0 && self.cop0[STATUS] & cause & 0xff00 != 0
    }

    /// Runs one instruction, or takes the interrupt that is due.
    #[inline]
    pub fn step(&mut self, bus: &mut impl Bus) {
        let current = self.pc;
        let slot = std::mem::take(&mut self.slot);
        self.steps += 1;
        self.cop0[CAUSE] = self.cop0[CAUSE] & !0x400 | u32::from(bus.line()) << 10;
        if self.cop0[STATUS] & 1 != 0 && self.cop0[STATUS] & self.cop0[CAUSE] & 0xff00 != 0 {
            let (n, value) = std::mem::take(&mut self.loaded);
            self.set(n, value);
            self.exception(INTERRUPT, current, slot);
            return;
        }
        if current & 3 != 0 {
            self.cop0[BAD_ADDRESS] = current;
            self.exception(ADDRESS_LOAD, current, slot);
            return;
        }
        let word = bus.load(current & 0x1fff_ffff, 4);
        self.pc = self.next;
        self.next = self.next.wrapping_add(4);
        if let Err(code) = self.run(bus, word) {
            self.exception(code, current, slot);
        }
    }

    fn branch(&mut self, taken: bool, word: u32) {
        if taken {
            self.next = self.pc.wrapping_add((i32::from(word as u16 as i16) << 2).cast_unsigned());
        }
        self.slot = true;
    }

    fn address(&mut self, at: u32, size: u32, store: bool) -> Result<u32, u32> {
        if at & (size - 1) != 0 {
            self.cop0[BAD_ADDRESS] = at;
            return Err(if store { ADDRESS_STORE } else { ADDRESS_LOAD });
        }
        Ok(at & 0x1fff_ffff)
    }

    #[allow(clippy::too_many_lines)]
    fn run(&mut self, bus: &mut impl Bus, word: u32) -> Result<(), u32> {
        let (rs, rt, rd, shift) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize, word >> 6 & 31);
        let (s, t) = (self.r[rs], self.r[rt]);
        // The load before this instruction lands now: past its operands, before its result.
        let (n, value) = std::mem::take(&mut self.loaded);
        self.set(n, value);
        let simm = i32::from(word as u16 as i16).cast_unsigned();
        let uimm = word & 0xffff;
        let at = s.wrapping_add(simm);
        let isolated = self.cop0[STATUS] & ISOLATED != 0;
        match word >> 26 {
            0 => {
                let value = match word & 63 {
                    0 => t << shift,
                    2 => t >> shift,
                    3 => (t.cast_signed() >> shift).cast_unsigned(),
                    4 => t << (s & 31),
                    6 => t >> (s & 31),
                    7 => (t.cast_signed() >> (s & 31)).cast_unsigned(),
                    op @ (8 | 9) => {
                        let link = self.next;
                        self.next = s;
                        self.slot = true;
                        if op == 8 {
                            return Ok(());
                        }
                        link
                    }
                    12 => return Err(SYSCALL),
                    13 => return Err(BREAK),
                    15 => return Ok(()),
                    16 => self.hi,
                    17 => {
                        self.hi = s;
                        return Ok(());
                    }
                    18 => self.lo,
                    19 => {
                        self.lo = s;
                        return Ok(());
                    }
                    op @ (24 | 25) => {
                        let product = if op == 24 {
                            (i64::from(s.cast_signed()) * i64::from(t.cast_signed())).cast_unsigned()
                        } else {
                            u64::from(s) * u64::from(t)
                        };
                        (self.hi, self.lo) = ((product >> 32) as u32, product as u32);
                        return Ok(());
                    }
                    26 => {
                        let (n, d) = (s.cast_signed(), t.cast_signed());
                        (self.lo, self.hi) = if d == 0 {
                            (if n >= 0 { u32::MAX } else { 1 }, s)
                        } else {
                            (n.wrapping_div(d).cast_unsigned(), n.wrapping_rem(d).cast_unsigned())
                        };
                        return Ok(());
                    }
                    27 => {
                        (self.lo, self.hi) = if t == 0 { (u32::MAX, s) } else { (s / t, s % t) };
                        return Ok(());
                    }
                    32 => s.cast_signed().checked_add(t.cast_signed()).ok_or(OVERFLOW)?.cast_unsigned(),
                    33 => s.wrapping_add(t),
                    34 => s.cast_signed().checked_sub(t.cast_signed()).ok_or(OVERFLOW)?.cast_unsigned(),
                    35 => s.wrapping_sub(t),
                    36 => s & t,
                    37 => s | t,
                    38 => s ^ t,
                    39 => !(s | t),
                    42 => u32::from(s.cast_signed() < t.cast_signed()),
                    43 => u32::from(s < t),
                    _ => return Err(RESERVED),
                };
                self.set(rd, value);
            }
            1 => {
                let taken = (s.cast_signed() < 0) == (rt & 1 == 0);
                if rt & 0x1e == 0x10 {
                    self.set(31, self.next);
                }
                self.branch(taken, word);
            }
            op @ (2 | 3) => {
                if op == 3 {
                    self.set(31, self.next);
                }
                self.next = self.pc & 0xf000_0000 | (word & 0x03ff_ffff) << 2;
                self.slot = true;
            }
            4 => self.branch(s == t, word),
            5 => self.branch(s != t, word),
            6 => self.branch(s.cast_signed() <= 0, word),
            7 => self.branch(s.cast_signed() > 0, word),
            8 => {
                let sum = s.cast_signed().checked_add(simm.cast_signed()).ok_or(OVERFLOW)?;
                self.set(rt, sum.cast_unsigned());
            }
            9 => self.set(rt, at),
            10 => self.set(rt, u32::from(s.cast_signed() < simm.cast_signed())),
            11 => self.set(rt, u32::from(s < simm)),
            12 => self.set(rt, s & uimm),
            13 => self.set(rt, s | uimm),
            14 => self.set(rt, s ^ uimm),
            15 => self.set(rt, word << 16),
            16 => match rs {
                0 => self.loaded = (rt, self.cop0[rd]),
                4 if rd == CAUSE => self.cop0[CAUSE] = self.cop0[CAUSE] & !0x300 | t & 0x300,
                4 if rd != PRID => self.cop0[rd] = t,
                16.. if word & 63 == 16 => {
                    let status = self.cop0[STATUS];
                    self.cop0[STATUS] = status & !0xf | status >> 2 & 0xf;
                }
                _ => {}
            },
            // No other coprocessor is there.
            17..=19 => {}
            op @ (32..=38) => {
                let size = [1, 2, 4, 4, 1, 2, 4][op as usize - 32];
                let whole = matches!(op, 34 | 38);
                let from = self.address(if whole { at & !3 } else { at }, size, false)?;
                let memory = if isolated { 0 } else { bus.load(from, size) };
                // A half of a word joins what the register holds, a load just before this one's.
                let held = self.r[rt];
                let by = 8 * (at & 3);
                let value = match op {
                    32 => i32::from(memory as u8 as i8).cast_unsigned(),
                    33 => i32::from(memory as u16 as i16).cast_unsigned(),
                    34 => memory << (24 - by) | held & ((1 << (24 - by)) - 1),
                    38 => memory >> by | held & !(u32::MAX >> by),
                    _ => memory,
                };
                self.loaded = (rt, value);
            }
            op @ (40 | 41 | 43) => {
                let size = 1 << (op - 40).min(2);
                let to = self.address(at, size, true)?;
                // With the cache cut off a store flushes a line of it and reaches no memory.
                if !isolated {
                    bus.store(to, size, t);
                }
            }
            op @ (42 | 46) if !isolated => {
                let to = at & 0x1fff_fffc;
                let (old, by) = (bus.load(to, 4), 8 * (at & 3));
                let value = if op == 42 { t >> (24 - by) | old & !(u32::MAX >> (24 - by)) } else { t << by | old & ((1 << by) - 1) };
                bus.store(to, 4, value);
            }
            42 | 46 => {}
            _ => return Err(RESERVED),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ram(Vec<u8>);

    impl Bus for Ram {
        fn load(&mut self, at: u32, size: u32) -> u32 {
            let at = at as usize & 0xfff;
            (0..size as usize).fold(0, |out, n| out | u32::from(self.0[at + n]) << (8 * n))
        }

        fn store(&mut self, at: u32, size: u32, value: u32) {
            let at = at as usize & 0xfff;
            self.0[at..at + size as usize].copy_from_slice(&value.to_le_bytes()[..size as usize]);
        }

        fn line(&self) -> bool {
            false
        }
    }

    fn run(words: &[u32], steps: usize) -> (Iop, Ram) {
        let mut ram = Ram(vec![0; 0x1000]);
        for (n, word) in words.iter().enumerate() {
            ram.store(4 * n as u32, 4, *word);
        }
        let mut iop = Iop::new();
        for _ in 0..steps {
            iop.step(&mut ram);
        }
        (iop, ram)
    }

    #[test]
    fn a_load_is_seen_one_instruction_late() {
        // addiu t0, 7; lw t0, 0(zero); addu t1, t0, zero; addu t2, t0, zero
        let (iop, _) = run(&[0x2408_0007, 0x8c08_0000, 0x0100_4821, 0x0100_5021], 4);
        assert_eq!((iop.r[9], iop.r[10]), (7, 0x2408_0007));
    }

    #[test]
    fn an_exception_in_a_slot_goes_back_to_its_branch() {
        // beq zero, zero, +1; syscall
        let (iop, _) = run(&[0x1000_0001, 0x0000_000c], 2);
        assert_eq!((iop.pc, iop.cop0[EPC], iop.cop0[CAUSE]), (0xbfc0_0180, 0xbfc0_0000, 1 << 31 | SYSCALL << 2));
    }
}
