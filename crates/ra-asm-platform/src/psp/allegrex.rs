//! The PSP's processor, an Allegrex: a 32-bit MIPS with the branch-likely and conditional-move
//! instructions of MIPS II and IV, bit fields, a float unit, an interrupt gate of its own beside the
//! status register, and the vector unit, of which this has the registers and their loads, stores
//! and moves (what a kernel that switches threads needs) and no arithmetic yet.
//!
//! A load is seen by the next instruction, which the processor waits for.

/// What the core reaches, by physical address. An access is aligned to its size.
pub trait Bus {
    fn load(&mut self, at: u32, size: u32) -> u32;
    fn store(&mut self, at: u32, size: u32, value: u32);
    /// Whether the interrupt controller asks for an interrupt.
    fn line(&self) -> bool;
}

const BAD_ADDRESS: usize = 8;
const COUNT: usize = 9;
const COMPARE: usize = 11;
const STATUS: usize = 12;
const CAUSE: usize = 13;
const EPC: usize = 14;
const PRID: usize = 15;
const CONFIG: usize = 16;
const SYSCALL_CODE: usize = 21;
const CPU_ID: usize = 22;
const VECTOR: usize = 25;
const ERROR_EPC: usize = 30;

/// The status register's bits: interrupts on, in an exception, in an error, vectors in the ROM.
const ENABLED: u32 = 1;
const EXCEPTION: u32 = 1 << 1;
const ERROR: u32 = 1 << 2;
const BEV: u32 = 1 << 22;
/// The interrupt controller's line among the cause's and the mask's bits.
const LINE: u32 = 1 << 10;

const INTERRUPT: u32 = 0;
const ADDRESS_LOAD: u32 = 4;
const ADDRESS_STORE: u32 = 5;
const SYSCALL: u32 = 8;
const BREAK: u32 = 9;
const RESERVED: u32 = 10;
const OVERFLOW: u32 = 12;

pub struct Allegrex {
    pub r: [u32; 32],
    pub hi: u32,
    pub lo: u32,
    pub pc: u32,
    pub next: u32,
    slot: bool,
    pub cop0: [u32; 32],
    /// The system coprocessor's other registers, which the kernel keeps values of its own in.
    pub kept: [u32; 32],
    /// The processor's own interrupt gate (`mfic`, `mtic`).
    pub gate: u32,
    /// The float unit's registers and its control register, whose bit 23 a comparison sets.
    pub f: [u32; 32],
    pub fcr31: u32,
    /// The vector unit's registers by number (matrix, column, row), and its control registers.
    pub v: [u32; 128],
    pub vector_control: [u32; 16],
    linked: bool,
    /// The processor waits for an interrupt (`halt`).
    pub halted: bool,
    pub steps: u64,
    /// The first instruction met that is not modelled, and where.
    pub unknown: Option<(u32, u32)>,
}

impl Allegrex {
    pub fn new(entry: u32) -> Self {
        let mut cop0 = [0; 32];
        cop0[STATUS] = BEV | ERROR;
        // The sizes of both caches, 16 KiB each, where the kernel reads them.
        cop0[CONFIG] = 2 << 9 | 3 << 6;
        cop0[VECTOR] = 0xbfc0_0200;
        Self {
            r: [0; 32],
            hi: 0,
            lo: 0,
            pc: entry,
            next: entry.wrapping_add(4),
            slot: false,
            cop0,
            kept: [0; 32],
            gate: 0,
            f: [0; 32],
            fcr31: 0xe00,
            v: [0; 128],
            vector_control: [0; 16],
            linked: false,
            halted: false,
            steps: 0,
            unknown: None,
        }
    }

    fn set(&mut self, n: usize, value: u32) {
        if n != 0 {
            self.r[n] = value;
        }
    }

    fn exception(&mut self, code: u32, current: u32, slot: bool) {
        if self.cop0[STATUS] & EXCEPTION == 0 {
            self.cop0[EPC] = if slot { current.wrapping_sub(4) } else { current };
            self.cop0[CAUSE] = self.cop0[CAUSE] & 0xff00 | u32::from(slot) << 31;
        }
        self.cop0[CAUSE] = self.cop0[CAUSE] & !0x7c | code << 2;
        self.cop0[STATUS] |= EXCEPTION;
        self.pc = if self.cop0[STATUS] & BEV != 0 { 0xbfc0_0200 } else { self.cop0[VECTOR] };
        self.next = self.pc.wrapping_add(4);
        self.slot = false;
        self.halted = false;
    }

    /// Whether an interrupt is there to be taken.
    pub fn interrupted(&self, bus: &impl Bus) -> bool {
        let status = self.cop0[STATUS];
        bus.line() && self.gate & 1 != 0 && status & (ENABLED | EXCEPTION | ERROR) == ENABLED && status & LINE != 0
    }

    /// Whether a `halt` is over: an interrupt is there, taken or not. The kernel's idle thread shuts
    /// the gate, waits, and opens it when it has the clock up again.
    pub fn woken(&self, bus: &impl Bus) -> bool {
        bus.line() && self.cop0[STATUS] & LINE != 0
    }

    /// Whether the processor is in a loop of nothing, which only an interrupt ends.
    pub fn idles(&self, bus: &mut impl Bus) -> bool {
        self.halted
            || !self.slot && {
                let word = bus.load(self.pc & 0x1fff_ffff, 4);
                let own = word >> 26 == 2 && (word & 0x3ff_ffff) << 2 == self.pc & 0x0fff_ffff || word == 0x1000_ffff;
                own && bus.load(self.pc.wrapping_add(4) & 0x1fff_ffff, 4) == 0
            }
    }

    /// Lets the time of `count` instructions pass with none run.
    pub fn pass(&mut self, count: u32) {
        self.cop0[COUNT] = self.cop0[COUNT].wrapping_add(count);
    }

    /// Runs one instruction, or takes the interrupt that is due.
    #[inline]
    pub fn step(&mut self, bus: &mut impl Bus) {
        let current = self.pc;
        let slot = std::mem::take(&mut self.slot);
        self.steps += 1;
        self.cop0[COUNT] = self.cop0[COUNT].wrapping_add(1);
        if self.interrupted(bus) {
            self.cop0[CAUSE] |= LINE;
            self.exception(INTERRUPT, current, slot);
            return;
        }
        self.cop0[CAUSE] &= !LINE;
        if self.halted {
            if !self.woken(bus) {
                self.pc = current;
                self.slot = slot;
                return;
            }
            self.halted = false;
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
            if code == RESERVED && self.unknown.is_none() {
                self.unknown = Some((current, word));
            }
            self.exception(code, current, slot);
        }
    }

    fn branch(&mut self, taken: bool, word: u32) {
        if taken {
            self.next = self.pc.wrapping_add((i32::from(word as u16 as i16) << 2).cast_unsigned());
        }
        self.slot = true;
    }

    /// A branch whose slot runs only when it is taken.
    fn likely(&mut self, taken: bool, word: u32) {
        if taken {
            self.branch(true, word);
        } else {
            self.pc = self.next;
            self.next = self.next.wrapping_add(4);
        }
    }

    fn jump(&mut self, target: u32) {
        // An instruction has no address but a whole word's: the kernel leaves flags of its own in the
        // low bits of a handler's address.
        self.next = target & !3;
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
        let (rs, rt, rd) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize);
        let (s, t) = (self.r[rs], self.r[rt]);
        let simm = i32::from(word as u16 as i16).cast_unsigned();
        let uimm = word & 0xffff;
        let at = s.wrapping_add(simm);
        match word >> 26 {
            0 => return self.special(word),
            1 => {
                let taken = (s.cast_signed() < 0) == (rt & 1 == 0);
                if rt & 0x1c != 0 && rt & 0x1c != 0x10 {
                    return Err(RESERVED);
                }
                if rt & 0x10 != 0 {
                    self.set(31, self.next);
                }
                if rt & 2 == 0 { self.branch(taken, word) } else { self.likely(taken, word) }
            }
            op @ (2 | 3) => {
                if op == 3 {
                    self.set(31, self.next);
                }
                self.jump(self.pc & 0xf000_0000 | (word & 0x03ff_ffff) << 2);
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
            16 => self.system(word)?,
            17 => self.float(word)?,
            18 => self.vector(word)?,
            20 => self.likely(s == t, word),
            21 => self.likely(s != t, word),
            22 => self.likely(s.cast_signed() <= 0, word),
            23 => self.likely(s.cast_signed() > 0, word),
            28 => match word & 63 {
                0 => self.halted = true,
                0x24 => self.set(rt, if rd == 0 { self.gate } else { 0 }),
                0x26 if rd == 0 => self.gate = t & 1,
                0x26 => {}
                // The debug unit's registers.
                0x3d => self.set(rt, 0),
                0x3f => {}
                _ => return Err(RESERVED),
            },
            31 => self.fields(word)?,
            op @ (32 | 33 | 35 | 36 | 37 | 48) => {
                let size = 1 << (op & 3).min(2);
                let from = self.address(at, size, false)?;
                let memory = bus.load(from, size);
                self.linked |= op == 48;
                self.set(
                    rt,
                    match op {
                        32 => i32::from(memory as u8 as i8).cast_unsigned(),
                        33 => i32::from(memory as u16 as i16).cast_unsigned(),
                        _ => memory,
                    },
                );
            }
            op @ (34 | 38) => {
                let (memory, by) = (bus.load(at & 0x1fff_fffc, 4), 8 * (at & 3));
                self.set(
                    rt,
                    if op == 34 { memory << (24 - by) | t & ((1 << (24 - by)) - 1) } else { memory >> by | t & !(u32::MAX >> by) },
                );
            }
            op @ (40 | 41 | 43) => {
                let size = 1 << (op & 3).min(2);
                let to = self.address(at, size, true)?;
                bus.store(to, size, t);
            }
            op @ (42 | 46) => {
                let to = at & 0x1fff_fffc;
                let (old, by) = (bus.load(to, 4), 8 * (at & 3));
                bus.store(to, 4, if op == 42 { t >> (24 - by) | old & !(u32::MAX >> (24 - by)) } else { t << by | old & ((1 << by) - 1) });
            }
            // The caches hold nothing memory does not.
            47 => {}
            49 => {
                let from = self.address(at, 4, false)?;
                self.f[rt] = bus.load(from, 4);
            }
            57 => {
                let to = self.address(at, 4, true)?;
                bus.store(to, 4, self.f[rt]);
            }
            56 => {
                let to = self.address(at, 4, true)?;
                if self.linked {
                    bus.store(to, 4, t);
                }
                let stored = std::mem::take(&mut self.linked);
                self.set(rt, u32::from(stored));
            }
            op @ (50 | 58) => {
                let at = self.address(at & !3, 4, op == 58)?;
                let n = (word >> 16 & 31 | (word & 3) << 5) as usize;
                if op == 50 { self.v[n] = bus.load(at, 4) } else { bus.store(at, 4, self.v[n]) }
            }
            op @ (54 | 62) => {
                let at = self.address(at & !3, 16, op == 62)?;
                let (matrix, line) = ((word >> 18 & 7) as usize, (word >> 16 & 3) as usize);
                for n in 0..4 {
                    // A column, or with the lowest bit set a row.
                    let register = if word & 1 == 0 { 4 * matrix + line + 32 * n } else { 4 * matrix + n + 32 * line };
                    let at = at + 4 * n as u32;
                    if op == 54 { self.v[register] = bus.load(at, 4) } else { bus.store(at, 4, self.v[register]) }
                }
            }
            // `vnop`, `vsync` and `vflush`.
            63 => {}
            _ => return Err(RESERVED),
        }
        Ok(())
    }

    fn special(&mut self, word: u32) -> Result<(), u32> {
        let (rs, rt, rd, shift) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize, word >> 6 & 31);
        let (s, t) = (self.r[rs], self.r[rt]);
        let signed = i64::from(s.cast_signed()) * i64::from(t.cast_signed());
        let unsigned = u64::from(s) * u64::from(t);
        let whole = u64::from(self.hi) << 32 | u64::from(self.lo);
        let value = match word & 63 {
            0 => t << shift,
            2 if rs == 1 => t.rotate_right(shift),
            2 => t >> shift,
            3 => (t.cast_signed() >> shift).cast_unsigned(),
            4 => t << (s & 31),
            6 if shift == 1 => t.rotate_right(s & 31),
            6 => t >> (s & 31),
            7 => (t.cast_signed() >> (s & 31)).cast_unsigned(),
            8 => {
                self.jump(s);
                return Ok(());
            }
            9 => {
                self.set(rd, self.next);
                self.jump(s);
                return Ok(());
            }
            op @ (10 | 11) => {
                if (t == 0) == (op == 10) {
                    self.set(rd, s);
                }
                return Ok(());
            }
            12 => {
                self.cop0[SYSCALL_CODE] = (word >> 6 & 0xf_ffff) << 2;
                return Err(SYSCALL);
            }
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
            22 => s.leading_zeros(),
            23 => s.leading_ones(),
            op @ (24 | 25 | 28 | 29 | 46 | 47) => {
                let product = match op {
                    24 => signed.cast_unsigned(),
                    25 => unsigned,
                    28 => whole.wrapping_add_signed(signed),
                    29 => whole.wrapping_add(unsigned),
                    46 => whole.wrapping_sub(signed.cast_unsigned()),
                    _ => whole.wrapping_sub(unsigned),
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
            44 => s.cast_signed().max(t.cast_signed()).cast_unsigned(),
            45 => s.cast_signed().min(t.cast_signed()).cast_unsigned(),
            _ => return Err(RESERVED),
        };
        self.set(rd, value);
        Ok(())
    }

    /// The bit fields and the byte orders.
    fn fields(&mut self, word: u32) -> Result<(), u32> {
        let (rs, rt, rd, low) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize, word >> 6 & 31);
        let (s, t) = (self.r[rs], self.r[rt]);
        match (word & 63, low) {
            (0, _) => self.set(rt, s >> low & u32::MAX >> (31 - rd as u32)),
            (4, _) => {
                let high = rd as u32;
                if high < low {
                    return Err(RESERVED);
                }
                let mask = u32::MAX >> (31 - (high - low)) << low;
                self.set(rt, t & !mask | s << low & mask);
            }
            (32, 2) => self.set(rd, t.swap_bytes().rotate_left(16)),
            (32, 3) => self.set(rd, t.swap_bytes()),
            (32, 16) => self.set(rd, i32::from(t as u8 as i8).cast_unsigned()),
            (32, 20) => self.set(rd, t.reverse_bits()),
            (32, 24) => self.set(rd, i32::from(t as u16 as i16).cast_unsigned()),
            _ => return Err(RESERVED),
        }
        Ok(())
    }

    fn system(&mut self, word: u32) -> Result<(), u32> {
        let (rt, rd) = ((word >> 16 & 31) as usize, (word >> 11 & 31) as usize);
        match word >> 21 & 31 {
            0 => self.set(rt, self.cop0[rd]),
            2 => self.set(rt, self.kept[rd]),
            4 => match rd {
                CAUSE => self.cop0[CAUSE] = self.cop0[CAUSE] & !0x300 | self.r[rt] & 0x300,
                PRID | CPU_ID | CONFIG | SYSCALL_CODE => {}
                COMPARE => {
                    self.cop0[COMPARE] = self.r[rt];
                    self.cop0[CAUSE] &= !(1 << 15);
                }
                _ => self.cop0[rd] = self.r[rt],
            },
            6 => self.kept[rd] = self.r[rt],
            16.. if word & 63 == 24 => {
                let error = self.cop0[STATUS] & ERROR != 0;
                self.pc = self.cop0[if error { ERROR_EPC } else { EPC }];
                self.next = self.pc.wrapping_add(4);
                self.cop0[STATUS] &= !(if error { ERROR } else { EXCEPTION });
                // The handlers leave the gate shut: the return opens it.
                self.gate = 1;
                self.linked = false;
            }
            _ => return Err(RESERVED),
        }
        Ok(())
    }

    fn float(&mut self, word: u32) -> Result<(), u32> {
        let (rt, fs, fd) = ((word >> 16 & 31) as usize, (word >> 11 & 31) as usize, (word >> 6 & 31) as usize);
        const CONDITION: u32 = 1 << 23;
        match word >> 21 & 31 {
            0 => self.set(rt, self.f[fs]),
            2 => self.set(rt, if fs == 31 { self.fcr31 } else { 0x3351 }),
            4 => self.f[fs] = self.r[rt],
            6 => {
                if fs == 31 {
                    self.fcr31 = self.r[rt];
                }
            }
            8 => {
                let taken = (self.fcr31 & CONDITION != 0) == (rt & 1 != 0);
                if rt & 2 == 0 { self.branch(taken, word) } else { self.likely(taken, word) }
            }
            16 => {
                let (a, b) = (f32::from_bits(self.f[fs]), f32::from_bits(self.f[rt]));
                let whole = |x: f32| if x.is_nan() { i32::MAX } else { x as i32 }.cast_unsigned();
                self.f[fd] = match word & 63 {
                    0 => (a + b).to_bits(),
                    1 => (a - b).to_bits(),
                    2 => (a * b).to_bits(),
                    3 => (a / b).to_bits(),
                    4 => a.sqrt().to_bits(),
                    5 => self.f[fs] & 0x7fff_ffff,
                    6 => self.f[fs],
                    7 => self.f[fs] ^ 0x8000_0000,
                    12 => whole(a.round_ties_even()),
                    13 => whole(a.trunc()),
                    14 => whole(a.ceil()),
                    15 => whole(a.floor()),
                    36 => whole(match self.fcr31 & 3 {
                        0 => a.round_ties_even(),
                        1 => a.trunc(),
                        2 => a.ceil(),
                        _ => a.floor(),
                    }),
                    op @ 48.. => {
                        let apart = a.is_nan() || b.is_nan();
                        let holds = op & 1 != 0 && apart || op & 2 != 0 && a == b || op & 4 != 0 && a < b;
                        self.fcr31 = self.fcr31 & !CONDITION | if holds { CONDITION } else { 0 };
                        return Ok(());
                    }
                    _ => return Err(RESERVED),
                };
            }
            20 if word & 63 == 32 => self.f[fd] = (self.f[fs].cast_signed() as f32).to_bits(),
            _ => return Err(RESERVED),
        }
        Ok(())
    }

    /// The vector unit's moves from and to the general registers.
    fn vector(&mut self, word: u32) -> Result<(), u32> {
        let (rt, n) = ((word >> 16 & 31) as usize, (word & 0xff) as usize);
        match (word >> 21 & 31, n >> 7) {
            (3, 0) => self.set(rt, self.v[n]),
            (7, 0) => self.v[n] = self.r[rt],
            (3, _) => self.set(rt, self.vector_control[n & 15]),
            (7, _) => self.vector_control[n & 15] = self.r[rt],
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

    fn run(words: &[u32], steps: usize, before: &[(usize, u32)]) -> Allegrex {
        let mut ram = Ram(vec![0; 0x1000]);
        for (n, word) in words.iter().enumerate() {
            ram.store(4 * n as u32, 4, *word);
        }
        let mut core = Allegrex::new(0x8000_0000);
        for (n, value) in before {
            core.r[*n] = *value;
        }
        for _ in 0..steps {
            core.step(&mut ram);
        }
        core
    }

    #[test]
    fn bit_fields_and_byte_orders() {
        // ext v0,a0,8,8; ins v1,a0,16,8; wsbh a1,a0; wsbw a2,a0; ror a3,a0,8; seb t0,a0
        let words = [0x7c82_3a00, 0x7c83_bc04, 0x7c04_28a0, 0x7c04_30e0, 0x0024_3a02, 0x7c04_4420];
        let core = run(&words, words.len(), &[(4, 0x1122_3384), (3, u32::MAX)]);
        assert_eq!(core.r[2..9], [0x33, 0xff84_ffff, 0x1122_3384, 0x2211_8433, 0x8433_2211, 0x8411_2233, 0xffff_ff84]);
    }

    #[test]
    fn a_likely_branch_not_taken_skips_its_slot() {
        // beql zero,a0,+4; addiu v0,zero,1; addiu v1,zero,2
        let core = run(&[0x5004_0004, 0x2402_0001, 0x2403_0002], 2, &[(4, 1)]);
        assert_eq!((core.r[2], core.r[3]), (0, 2));
    }

    #[test]
    fn a_syscall_leaves_its_number() {
        // syscall 0x2015
        let core = run(&[0x0008_054c], 1, &[]);
        assert_eq!((core.cop0[SYSCALL_CODE], core.cop0[CAUSE] >> 2 & 31), (0x2015 << 2, SYSCALL));
    }
}
