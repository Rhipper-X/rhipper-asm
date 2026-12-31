//! The SM83 of the Game Boy: its statements and its interpreter. Every access of the processor and
//! every cycle without one goes to its [`Bus`], in their order.

use std::sync::LazyLock;

use crate::code::isa::{Flow, Hole, Insn, Isa, Table, put};

const Z: u8 = 0x80;
const N: u8 = 0x40;
const H: u8 = 0x20;
const C: u8 = 0x10;

const REGISTERS: [&str; 8] = ["B", "C", "D", "E", "H", "L", "U8(HL)", "A"];
const PAIRS: [&str; 4] = ["BC", "DE", "HL", "SP"];
const CONDITIONS: [&str; 4] = ["!Z", "Z", "!CY", "CY"];
/// The operations on `A`: the function that also works out the flags, and the operator.
const SUMS: [(&str, &str); 8] =
    [("ADD", "+="), ("ADC", ""), ("SUB", "-="), ("SBC", ""), ("AND", "&="), ("XOR", "^="), ("OR", "|="), ("CMP", "")];
const TURNS: [&str; 8] = ["RLC", "RRC", "RL", "RR", "SLA", "SRA", "SWAP", "SRL"];

/// An address in the last page, as the byte that is left of it.
fn page(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at] = value as u8;
    value & !0xff == 0xff00
}

/// The addresses that have a short call.
pub(crate) fn restart(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    value == u32::from(bytes[at] & 0x38)
}

pub struct Sm83;

pub static SM83: Sm83 = Sm83;

pub fn table() -> &'static Table {
    static TABLE: LazyLock<Table> = LazyLock::new(|| Table::new(&SM83));
    &TABLE
}

/// How many bytes an instruction has.
pub fn length(opcode: u8) -> usize {
    match opcode {
        0x01 | 0x08 | 0x11 | 0x21 | 0x31 | 0xc2..=0xc4 | 0xca | 0xcc | 0xcd | 0xd2 | 0xd4 | 0xda | 0xdc | 0xea | 0xfa => 3,
        0x10 | 0x18 | 0x20 | 0x28 | 0x30 | 0x38 | 0xcb | 0xe0 | 0xe8 | 0xf0 | 0xf8 => 2,
        _ if opcode & 0xc7 == 0x06 || opcode & 0xc7 == 0xc6 => 2,
        _ => 1,
    }
}

/// An operation on `A`. The flags are that of the carry and all of them.
pub(crate) fn sum(i: &mut Insn, which: usize, loud: bool, [carry, all]: [u8; 2], value: &dyn Fn(&mut Insn)) {
    let (name, operator) = SUMS[which];
    if which == 7 {
        i.push("CMP(A, ");
        value(i);
        i.push(")");
    } else if loud || operator.is_empty() {
        i.push(name).push("(");
        value(i);
        i.push(")");
    } else {
        i.push("A ").push(operator).push(" ");
        value(i);
    }
    i.reads = if matches!(which, 1 | 3) { u16::from(carry) } else { 0 };
    i.writes = u16::from(all);
    i.tells = (which != 7).then_some("A");
}

impl Isa for Sm83 {
    fn name(&self) -> &'static str {
        "sm83"
    }

    fn header(&self) -> &'static str {
        concat!(include_str!("code/pairs.h"), "\n", include_str!("code/sm83.h"))
    }

    fn read(&self, bytes: &[u8], at: u32, _: u8, live: u16) -> Option<Insn> {
        let opcode = *bytes.first()?;
        let len = length(opcode);
        if bytes.len() < len {
            return None;
        }
        let mut i = Insn { len, ..Insn::default() };
        let byte = |n: usize| u32::from(bytes[n]);
        let word = || byte(1) | byte(2) << 8;
        let (row, column) = (usize::from(opcode >> 3 & 7), usize::from(opcode & 7));
        let pair = PAIRS[usize::from(opcode >> 4 & 3)];
        let loud = |mask: u8| live & u16::from(mask) != 0;
        let all = u16::from(Z | N | H | C);
        let to = |i: &mut Insn, flow: Flow, target: u32, hole: Hole| {
            i.flow = flow;
            i.target = Some(target);
            i.holes.push(hole);
        };
        let under = |i: &mut Insn, cond: usize| {
            i.cond = Some(CONDITIONS[cond].to_owned());
            i.reads = u16::from(if cond < 2 { Z } else { C });
        };
        match opcode {
            0x00 => _ = i.push("NOP()"),
            0x08 => {
                i.push("U16(").hex(word(), 4, put::le16, 1);
                i.push(") = SP");
            }
            0x10 => {
                i.push("STOP(").hex(byte(1), 2, put::u8, 1);
                i.push(")");
                i.odd = true;
            }
            0x18 | 0x20 | 0x28 | 0x30 | 0x38 => {
                if opcode != 0x18 {
                    under(&mut i, row & 3);
                }
                let target = at.wrapping_add(2).wrapping_add(bytes[1] as i8 as u32) & 0xffff;
                to(&mut i, Flow::Goto, target, Hole { put: put::rel8, at: 1 });
            }
            0x01 | 0x11 | 0x21 | 0x31 => {
                i.push(pair).push(" = ").hex(word(), 4, put::le16, 1);
            }
            0x09 | 0x19 | 0x29 | 0x39 => {
                i.writes = u16::from(N | H | C);
                if loud(N | H | C) {
                    i.push("ADD_HL(").push(pair).push(")");
                } else {
                    i.push("HL += ").push(pair);
                }
            }
            0x02 | 0x0a | 0x12 | 0x1a | 0x22 | 0x2a | 0x32 | 0x3a => {
                let place = ["U8(BC)", "U8(DE)", "U8(HL++)", "U8(HL--)"][usize::from(opcode >> 4)];
                if opcode & 8 == 0 {
                    i.push(place).push(" = A");
                } else {
                    i.push("A = ").push(place);
                }
            }
            0x03 | 0x13 | 0x23 | 0x33 => _ = i.push(pair).push("++"),
            0x0b | 0x1b | 0x2b | 0x3b => _ = i.push(pair).push("--"),
            0x07 | 0x0f | 0x17 | 0x1f => {
                i.push(["RLCA()", "RRCA()", "RLA()", "RRA()"][row]);
                i.reads = if row > 1 { u16::from(C) } else { 0 };
                i.writes = all;
            }
            0x27 => {
                i.push("DAA()");
                i.reads = u16::from(N | H | C);
                i.writes = u16::from(Z | H | C);
                i.tells = Some("A");
            }
            0x2f => {
                i.push(if loud(N | H) { "CPL()" } else { "A = ~A" });
                i.writes = u16::from(N | H);
            }
            0x37 => {
                i.push(if loud(N | H) { "SCF()" } else { "CY = 1" });
                i.writes = u16::from(N | H | C);
            }
            0x3f => {
                i.push(if loud(N | H) { "CCF()" } else { "CY = !CY" });
                i.reads = u16::from(C);
                i.writes = u16::from(N | H | C);
            }
            0x00..=0x3f if column == 6 => {
                i.push(REGISTERS[row]).push(" = ").hex(byte(1), 2, put::u8, 1);
            }
            0x00..=0x3f => {
                let up = column == 4;
                i.writes = u16::from(Z | N | H);
                if loud(Z | N | H) {
                    i.push(if up { "INC(" } else { "DEC(" }).push(REGISTERS[row]).push(")");
                } else {
                    i.push(REGISTERS[row]).push(if up { "++" } else { "--" });
                }
                i.tells = Some(REGISTERS[row]).filter(|_| row != 6);
            }
            0x76 => _ = i.push("HALT()"),
            0x40..=0x7f => _ = i.push(REGISTERS[row]).push(" = ").push(REGISTERS[column]),
            0x80..=0xbf => sum(&mut i, row, loud(Z | N | H | C), [C, Z | N | H | C], &|i| _ = i.push(REGISTERS[column])),
            0xc0 | 0xc8 | 0xd0 | 0xd8 => {
                under(&mut i, row & 3);
                i.flow = Flow::Back;
                i.push("return");
            }
            0xc9 | 0xd9 => {
                i.flow = Flow::Back;
                i.push(if opcode == 0xc9 { "return" } else { "RETURN_IRQ()" });
                i.odd = false;
            }
            0xc1 | 0xd1 | 0xe1 => _ = i.push(pair).push(" = POP()"),
            0xf1 => {
                i.push("SET_AF(POP())");
                i.writes = all;
            }
            0xc5 | 0xd5 | 0xe5 => _ = i.push("PUSH(").push(pair).push(")"),
            0xf5 => {
                i.push("PUSH(AF())");
                i.reads = all;
            }
            0xc3 | 0xc2 | 0xca | 0xd2 | 0xda => {
                if opcode != 0xc3 {
                    under(&mut i, row & 3);
                }
                to(&mut i, Flow::Goto, word(), Hole { put: put::le16, at: 1 });
            }
            0xcd | 0xc4 | 0xcc | 0xd4 | 0xdc => {
                if opcode != 0xcd {
                    under(&mut i, row & 3);
                }
                to(&mut i, Flow::Call, word(), Hole { put: put::le16, at: 1 });
            }
            0xe9 => {
                i.push("JUMP_TO(HL)");
                i.flow = Flow::Out;
            }
            0xe0 | 0xf0 => {
                let high = opcode == 0xf0;
                i.push(if high { "A = U8(" } else { "U8(" }).hex(0xff00 | byte(1), 4, page, 1);
                i.push(if high { ")" } else { ") = A" });
            }
            0xea | 0xfa => {
                let load = opcode == 0xfa;
                i.push(if load { "A = U8(" } else { "U8(" }).hex(word(), 4, put::le16, 1);
                i.push(if load { ")" } else { ") = A" });
            }
            0xe2 => _ = i.push("IO(C) = A"),
            0xf2 => _ = i.push("A = IO(C)"),
            0xe8 | 0xf8 => {
                i.writes = all;
                let stack = opcode == 0xe8;
                if loud(H | C | Z | N) {
                    i.push(if stack { "ADD_SP(" } else { "HL = SP_PLUS(" }).hex(byte(1), 2, put::u8, 1);
                    i.push(")");
                } else {
                    let away = i32::from(bytes[1] as i8);
                    i.push(if stack { "SP " } else { "HL = SP " }).push(if away < 0 { "-" } else { "+" }).push(if stack {
                        "= "
                    } else {
                        " "
                    });
                    i.hex(away.unsigned_abs(), 2, if away < 0 { put::minus } else { put::plus }, 1);
                }
            }
            0xf9 => _ = i.push("SP = HL"),
            0xf3 => _ = i.push("DI()"),
            0xfb => _ = i.push("EI()"),
            0xcb => {
                let opcode = bytes[1];
                let (row, place) = (usize::from(opcode >> 3 & 7), REGISTERS[usize::from(opcode & 7)]);
                let bit = row.to_string();
                match opcode >> 6 {
                    0 => {
                        i.writes = all;
                        i.reads = if matches!(row, 2 | 3) { u16::from(C) } else { 0 };
                        i.tells = Some(place).filter(|p| p.len() == 1);
                        match row {
                            4 if !loud(Z | N | H | C) => i.push(place).push(" <<= 1"),
                            7 if !loud(Z | N | H | C) => i.push(place).push(" >>= 1"),
                            _ => i.push(TURNS[row]).push("(").push(place).push(")"),
                        };
                    }
                    1 => {
                        i.writes = u16::from(Z | N | H);
                        i.push(if loud(N | H) { "TEST_BIT(" } else { "Z = !BIT(" }).push(place).push(", ").push(&bit).push(")");
                    }
                    n => _ = i.push(if n == 2 { "CLEAR_BIT(" } else { "SET_BIT(" }).push(place).push(", ").push(&bit).push(")"),
                }
            }
            _ if column == 7 => {
                to(&mut i, Flow::Call, u32::from(opcode & 0x38), Hole { put: restart, at: 0 });
                // Empty ROM is full of this one.
                i.odd = opcode == 0xff;
            }
            _ if column == 6 => sum(&mut i, row, loud(Z | N | H | C), [C, Z | N | H | C], &|i| i.hex(byte(1), 2, put::u8, 1)),
            _ => return None,
        }
        Some(i)
    }

    fn shapes(&self) -> Vec<(Vec<u8>, u8)> {
        // The negative of the two instructions that take a signed byte has a text of its own.
        let plain = (0..=255u8).filter(|op| *op != 0xcb).map(|op| (vec![op, 0, 0], 0));
        let minus = [0xe8, 0xf8].map(|op| (vec![op, 0xff, 0], 0));
        plain.chain(minus).chain((0..=255u8).map(|op| (vec![0xcb, op, 0], 0))).collect()
    }

    fn lives(&self) -> &'static [u16] {
        &[0, (Z | C) as u16, 0xffff]
    }

    fn flags(&self) -> u16 {
        u16::from(Z | N | H | C)
    }

    fn zero_sign(&self) -> u16 {
        u16::from(Z)
    }

    fn tellers(&self) -> &'static [&'static str] {
        &["A", "B", "C", "D", "E", "H", "L"]
    }

    fn told(&self) -> &'static [(&'static str, &'static str)] {
        &[("Z", "R == 0"), ("!Z", "R != 0")]
    }

    fn test(&self, register: &str) -> Option<String> {
        (register == "A").then(|| "CMP(A, 0x00)".to_owned())
    }

    fn compares(&self) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
        &[("CMP", &[("Z", "=="), ("!Z", "!="), ("CY", "<"), ("!CY", ">=")])]
    }

    fn nop(&self) -> &'static [u8] {
        &[0]
    }
}

/// What the processor is wired to. Each call is one of its cycles, a quarter of the clock.
pub trait Bus {
    fn read(&mut self, at: u16) -> u8;
    fn write(&mut self, at: u16, value: u8);
    fn idle(&mut self);
    /// The interrupts that are asked for and let through.
    fn asked(&mut self) -> u8;
    /// One of them is taken.
    fn take(&mut self, bit: u8);
    /// What `STOP` does, which on the later console is a change of the clock.
    fn stop(&mut self) {}
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Core {
    pub a: u8,
    pub f: u8,
    /// `B`, `C`, `D`, `E`, `H` and `L`.
    pub r: [u8; 6],
    pub sp: u16,
    pub pc: u16,
    pub enabled: bool,
    /// `EI` counts after the next instruction.
    pub soon: bool,
    pub halted: bool,
    pub stuck: bool,
}

impl Core {
    fn fetch(&mut self, bus: &mut dyn Bus) -> u8 {
        let value = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        value
    }

    fn word(&mut self, bus: &mut dyn Bus) -> u16 {
        let low = self.fetch(bus);
        u16::from_le_bytes([low, self.fetch(bus)])
    }

    /// `BC`, `DE`, `HL` or `SP`.
    pub fn pair(&self, n: usize) -> u16 {
        if n == 3 { self.sp } else { u16::from_be_bytes([self.r[2 * n], self.r[2 * n + 1]]) }
    }

    pub fn set_pair(&mut self, n: usize, value: u16) {
        if n == 3 {
            self.sp = value;
        } else {
            self.r[2 * n..2 * n + 2].copy_from_slice(&value.to_be_bytes());
        }
    }

    fn get(&mut self, bus: &mut dyn Bus, n: usize) -> u8 {
        match n {
            6 => bus.read(self.pair(2)),
            7 => self.a,
            _ => self.r[n],
        }
    }

    fn set(&mut self, bus: &mut dyn Bus, n: usize, value: u8) {
        match n {
            6 => bus.write(self.pair(2), value),
            7 => self.a = value,
            _ => self.r[n] = value,
        }
    }

    fn push(&mut self, bus: &mut dyn Bus, value: u16) {
        let [low, high] = value.to_le_bytes();
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, high);
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, low);
    }

    fn pop(&mut self, bus: &mut dyn Bus) -> u16 {
        let low = bus.read(self.sp);
        let high = bus.read(self.sp.wrapping_add(1));
        self.sp = self.sp.wrapping_add(2);
        u16::from_le_bytes([low, high])
    }

    fn flags(&mut self, z: bool, n: bool, h: bool, c: bool) {
        self.f = u8::from(z) << 7 | u8::from(n) << 6 | u8::from(h) << 5 | u8::from(c) << 4;
    }

    fn carry(&self) -> u8 {
        self.f >> 4 & 1
    }

    fn sum(&mut self, which: usize, v: u8) {
        let a = self.a;
        let carry = if matches!(which, 1 | 3) { self.carry() } else { 0 };
        match which {
            0 | 1 => {
                let all = u16::from(a) + u16::from(v) + u16::from(carry);
                self.a = all as u8;
                self.flags(self.a == 0, false, (a & 15) + (v & 15) + carry > 15, all > 0xff);
            }
            2 | 3 | 7 => {
                let all = i16::from(a) - i16::from(v) - i16::from(carry);
                self.flags(all as u8 == 0, true, i16::from(a & 15) - i16::from(v & 15) - i16::from(carry) < 0, all < 0);
                if which != 7 {
                    self.a = all as u8;
                }
            }
            _ => {
                self.a = match which {
                    4 => a & v,
                    5 => a ^ v,
                    _ => a | v,
                };
                self.flags(self.a == 0, false, which == 4, false);
            }
        }
    }

    fn turn(&mut self, which: usize, v: u8) -> u8 {
        let carry = self.carry();
        let (out, bit) = match which {
            0 => (v.rotate_left(1), v >> 7),
            1 => (v.rotate_right(1), v & 1),
            2 => (v << 1 | carry, v >> 7),
            3 => (v >> 1 | carry << 7, v & 1),
            4 => (v << 1, v >> 7),
            5 => ((v as i8 >> 1) as u8, v & 1),
            6 => (v.rotate_left(4), 0),
            _ => (v >> 1, v & 1),
        };
        self.flags(out == 0, false, false, bit != 0);
        out
    }

    fn condition(&self, which: usize) -> bool {
        let flag = if which & 2 == 0 { Z } else { C };
        (self.f & flag != 0) == (which & 1 != 0)
    }

    /// `SP` and a signed byte.
    fn beside_stack(&mut self, bus: &mut dyn Bus) -> u16 {
        let away = self.fetch(bus);
        let low = self.sp as u8;
        self.flags(false, false, (low & 15) + (away & 15) > 15, u16::from(low) + u16::from(away) > 0xff);
        self.sp.wrapping_add(away as i8 as u16)
    }

    fn decimal(&mut self) {
        let mut a = self.a;
        let mut carry = self.f & C != 0;
        if self.f & N == 0 {
            if carry || a > 0x99 {
                a = a.wrapping_add(0x60);
                carry = true;
            }
            if self.f & H != 0 || self.a & 15 > 9 {
                a = a.wrapping_add(6);
            }
        } else {
            if carry {
                a = a.wrapping_sub(0x60);
            }
            if self.f & H != 0 {
                a = a.wrapping_sub(6);
            }
        }
        self.a = a;
        let n = self.f & N != 0;
        self.flags(a == 0, n, false, carry);
    }

    /// Takes an interrupt that is due, or runs an instruction.
    pub fn step(&mut self, bus: &mut dyn Bus) {
        let asked = bus.asked();
        if self.halted {
            if asked == 0 {
                bus.idle();
                return;
            }
            self.halted = false;
        }
        if self.enabled && asked != 0 {
            let bit = asked.trailing_zeros() as u8;
            self.enabled = false;
            bus.idle();
            bus.idle();
            self.push(bus, self.pc);
            bus.idle();
            bus.take(bit);
            self.pc = 0x40 + 8 * u16::from(bit);
            return;
        }
        self.enabled |= std::mem::take(&mut self.soon);
        if self.stuck {
            bus.idle();
            return;
        }
        let opcode = self.fetch(bus);
        let (row, column) = (usize::from(opcode >> 3 & 7), usize::from(opcode & 7));
        let pair = usize::from(opcode >> 4 & 3);
        match opcode {
            0x00 => {}
            0x08 => {
                let at = self.word(bus);
                let [low, high] = self.sp.to_le_bytes();
                bus.write(at, low);
                bus.write(at.wrapping_add(1), high);
            }
            0x10 => {
                self.fetch(bus);
                bus.stop();
            }
            0x18 | 0x20 | 0x28 | 0x30 | 0x38 => {
                let away = self.fetch(bus);
                if opcode == 0x18 || self.condition(row & 3) {
                    bus.idle();
                    self.pc = self.pc.wrapping_add(away as i8 as u16);
                }
            }
            0x01 | 0x11 | 0x21 | 0x31 => {
                let value = self.word(bus);
                self.set_pair(pair, value);
            }
            0x09 | 0x19 | 0x29 | 0x39 => {
                let (a, b) = (self.pair(2), self.pair(pair));
                bus.idle();
                let (all, over) = a.overflowing_add(b);
                self.set_pair(2, all);
                self.flags(self.f & Z != 0, false, (a & 0xfff) + (b & 0xfff) > 0xfff, over);
            }
            0x02 | 0x0a | 0x12 | 0x1a | 0x22 | 0x2a | 0x32 | 0x3a => {
                let at = self.pair(pair.min(2));
                if opcode & 8 == 0 {
                    bus.write(at, self.a);
                } else {
                    self.a = bus.read(at);
                }
                match pair {
                    2 => self.set_pair(2, at.wrapping_add(1)),
                    3 => self.set_pair(2, at.wrapping_sub(1)),
                    _ => {}
                }
            }
            0x03 | 0x13 | 0x23 | 0x33 | 0x0b | 0x1b | 0x2b | 0x3b => {
                bus.idle();
                let by = if opcode & 8 == 0 { 1 } else { 0xffff };
                self.set_pair(pair, self.pair(pair).wrapping_add(by));
            }
            0x07 | 0x0f | 0x17 | 0x1f => {
                self.a = self.turn(row, self.a);
                self.f &= !Z;
            }
            0x27 => self.decimal(),
            0x2f => {
                self.a = !self.a;
                self.f |= N | H;
            }
            0x37 => self.f = self.f & Z | C,
            0x3f => self.f = self.f & (Z | C) ^ C,
            0x00..=0x3f if column == 6 => {
                let value = self.fetch(bus);
                self.set(bus, row, value);
            }
            0x00..=0x3f => {
                let old = self.get(bus, row);
                let up = column == 4;
                let new = if up { old.wrapping_add(1) } else { old.wrapping_sub(1) };
                self.set(bus, row, new);
                self.flags(new == 0, !up, old & 15 == if up { 15 } else { 0 }, self.f & C != 0);
            }
            0x76 => {
                // With the interrupts off and one waiting it does not stop.
                self.halted = self.enabled || bus.asked() == 0;
            }
            0x40..=0x7f => {
                let value = self.get(bus, column);
                self.set(bus, row, value);
            }
            0x80..=0xbf => {
                let value = self.get(bus, column);
                self.sum(row, value);
            }
            0xc0 | 0xc8 | 0xd0 | 0xd8 => {
                bus.idle();
                if self.condition(row & 3) {
                    self.pc = self.pop(bus);
                    bus.idle();
                }
            }
            0xc9 | 0xd9 => {
                self.pc = self.pop(bus);
                bus.idle();
                self.enabled |= opcode == 0xd9;
            }
            0xc1 | 0xd1 | 0xe1 => {
                let value = self.pop(bus);
                self.set_pair(pair, value);
            }
            0xf1 => {
                let [f, a] = self.pop(bus).to_le_bytes();
                (self.a, self.f) = (a, f & 0xf0);
            }
            0xc5 | 0xd5 | 0xe5 => {
                bus.idle();
                self.push(bus, self.pair(pair));
            }
            0xf5 => {
                bus.idle();
                self.push(bus, u16::from_le_bytes([self.f, self.a]));
            }
            0xc3 | 0xc2 | 0xca | 0xd2 | 0xda => {
                let to = self.word(bus);
                if opcode == 0xc3 || self.condition(row & 3) {
                    bus.idle();
                    self.pc = to;
                }
            }
            0xcd | 0xc4 | 0xcc | 0xd4 | 0xdc => {
                let to = self.word(bus);
                if opcode == 0xcd || self.condition(row & 3) {
                    bus.idle();
                    self.push(bus, self.pc);
                    self.pc = to;
                }
            }
            0xe9 => self.pc = self.pair(2),
            0xe0 | 0xf0 => {
                let at = 0xff00 | u16::from(self.fetch(bus));
                if opcode == 0xe0 {
                    bus.write(at, self.a);
                } else {
                    self.a = bus.read(at);
                }
            }
            0xe2 => bus.write(0xff00 | u16::from(self.r[1]), self.a),
            0xf2 => self.a = bus.read(0xff00 | u16::from(self.r[1])),
            0xea => {
                let at = self.word(bus);
                bus.write(at, self.a);
            }
            0xfa => {
                let at = self.word(bus);
                self.a = bus.read(at);
            }
            0xe8 => {
                self.sp = self.beside_stack(bus);
                bus.idle();
                bus.idle();
            }
            0xf8 => {
                let value = self.beside_stack(bus);
                self.set_pair(2, value);
                bus.idle();
            }
            0xf9 => {
                bus.idle();
                self.sp = self.pair(2);
            }
            0xf3 => self.enabled = false,
            0xfb => self.soon = !self.enabled,
            0xcb => {
                let opcode = self.fetch(bus);
                let (row, column) = (usize::from(opcode >> 3 & 7), usize::from(opcode & 7));
                let value = self.get(bus, column);
                match opcode >> 6 {
                    0 => {
                        let new = self.turn(row, value);
                        self.set(bus, column, new);
                    }
                    1 => self.flags(value >> row & 1 == 0, false, true, self.f & C != 0),
                    2 => self.set(bus, column, value & !(1 << row)),
                    _ => self.set(bus, column, value | 1 << row),
                }
            }
            _ if column == 7 => {
                bus.idle();
                self.push(bus, self.pc);
                self.pc = u16::from(opcode & 0x38);
            }
            _ if column == 6 => {
                let value = self.fetch(bus);
                self.sum(row, value);
            }
            _ => self.stuck = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_instruction_reads_back() {
        let table = table();
        for (mut bytes, _) in SM83.shapes() {
            if bytes[0] != 0xcb && !(bytes[0] & 0xf7 == 0xe8 && bytes[1] == 0xff) {
                bytes[1..].copy_from_slice(&[0x34, 0x12]);
            }
            for live in SM83.lives() {
                let Some(insn) = table.isa.read(&bytes, 0x4000, 0, *live) else { continue };
                let made = table.make("", insn.flow, insn.cond.as_deref(), &insn.text, insn.target, 0x4000);
                assert!(made.iter().any(|m| m.bytes == bytes[..insn.len]), "{bytes:02x?} {insn:?} {made:?}");
            }
        }
    }

    #[test]
    fn decimal_numbers_add_and_subtract() {
        let mut core = Core { a: 0x45, ..Core::default() };
        core.sum(0, 0x38);
        core.decimal();
        assert_eq!(core.a, 0x83);
        core.sum(2, 0x38);
        core.decimal();
        assert_eq!(core.a, 0x45);
    }
}
