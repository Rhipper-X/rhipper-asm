//! The Z80: its statements and its interpreter, with the index registers' halves and the shifts
//! that its maker left out of the book. The two flags without a name stay zero.

use std::sync::LazyLock;

use crate::code::isa::{Flow, Hole, Insn, Isa, Table, put};
use crate::sm83::{restart, sum};

const S: u8 = 0x80;
const Z: u8 = 0x40;
const H: u8 = 0x10;
const P: u8 = 0x04;
const N: u8 = 0x02;
const C: u8 = 0x01;
const ALL: u8 = S | Z | H | P | N | C;

const REGISTERS: [&str; 8] = ["B", "C", "D", "E", "H", "L", "", "A"];
const HALVES: [[&str; 2]; 3] = [["H", "L"], ["IXH", "IXL"], ["IYH", "IYL"]];
const INDEXES: [&str; 3] = ["HL", "IX", "IY"];
const CONDITIONS: [(&str, u8); 8] = [("!Z", Z), ("Z", Z), ("!CY", C), ("CY", C), ("!PV", P), ("PV", P), ("!S", S), ("S", S)];
const TURNS: [&str; 8] = ["RLC", "RRC", "RL", "RR", "SLA", "SRA", "SLL", "SRL"];
const BLOCKS: [[&str; 4]; 4] =
    [["LDI", "CPI", "INI", "OUTI"], ["LDD", "CPD", "IND", "OUTD"], ["LDIR", "CPIR", "INIR", "OTIR"], ["LDDR", "CPDR", "INDR", "OTDR"]];

pub struct Z80;

pub fn table() -> &'static Table {
    static TABLE: LazyLock<Table> = LazyLock::new(|| Table::new(&Z80));
    &TABLE
}

/// Whether an instruction has `HL` or a part of it, which a prefix makes `IX` or `IY`.
fn indexed(opcode: u8) -> bool {
    let (row, column) = (opcode >> 3 & 7, opcode & 7);
    match opcode {
        0x09 | 0x19 | 0x21..=0x26 | 0x29..=0x2e | 0x34..=0x36 | 0x39 | 0xcb | 0xe1 | 0xe3 | 0xe5 | 0xe9 | 0xf9 => true,
        0x76 => false,
        0x40..=0x7f => matches!(row, 4..=6) || matches!(column, 4..=6),
        0x80..=0xbf => matches!(column, 4..=6),
        _ => false,
    }
}

/// Whether an instruction has the byte at `HL`.
fn in_memory(opcode: u8) -> bool {
    match opcode {
        0x34..=0x36 => true,
        0x76 => false,
        0x40..=0x7f => opcode & 7 == 6 || opcode >> 3 & 7 == 6,
        0x80..=0xbf => opcode & 7 == 6,
        _ => false,
    }
}

/// How many bytes an instruction without a prefix has.
fn length(opcode: u8) -> usize {
    match opcode {
        0x01 | 0x11 | 0x21 | 0x31 | 0x22 | 0x2a | 0x32 | 0x3a | 0xc3 | 0xcd => 3,
        0x10 | 0x18 | 0x20 | 0x28 | 0x30 | 0x38 | 0xcb | 0xd3 | 0xdb => 2,
        0xc0..=0xff if matches!(opcode & 7, 2 | 4) => 3,
        _ if opcode & 0xc7 == 0x06 || opcode & 0xc7 == 0xc6 => 2,
        _ => 1,
    }
}

/// The operand of an instruction that is a register or the byte at an index register.
struct Place {
    index: usize,
    /// The distance, and where it is in the instruction.
    away: (i8, usize),
    /// The instruction has a byte in memory, and `H` and `L` are themselves beside it.
    memory: bool,
}

impl Place {
    fn push(&self, i: &mut Insn, n: usize) {
        match n {
            6 if self.index == 0 => _ = i.push("U8(HL)"),
            6 => {
                let away = i32::from(self.away.0);
                i.push("U8(").push(INDEXES[self.index]).push(if away < 0 { " - " } else { " + " });
                i.hex(away.unsigned_abs(), 2, if away < 0 { put::minus } else { put::plus }, self.away.1);
                i.push(")");
            }
            _ => _ = i.push(self.name(n)),
        }
    }

    fn name(&self, n: usize) -> &'static str {
        if matches!(n, 4 | 5) && !self.memory { HALVES[self.index][n - 4] } else { REGISTERS[n] }
    }

    /// The register the flags tell of.
    fn told(&self, n: usize) -> Option<&'static str> {
        (n != 6).then(|| self.name(n)).filter(|name| name.len() == 1)
    }
}

fn shift(i: &mut Insn, opcode: u8, place: &Place, live: u16) {
    let (row, n) = (usize::from(opcode >> 3 & 7), usize::from(opcode & 7));
    let bit = row.to_string();
    // With an index register the result may go to a register as well.
    let n = if place.index > 0 {
        if n != 6 && opcode >> 6 != 1 {
            i.push(REGISTERS[n]).push(" = ");
        }
        6
    } else {
        n
    };
    let loud = live & u16::from(ALL) != 0;
    match opcode >> 6 {
        0 => {
            i.writes = u16::from(ALL);
            i.reads = if matches!(row, 2 | 3) { u16::from(C) } else { 0 };
            i.tells = place.told(n);
            if !loud && matches!(row, 4 | 7) {
                place.push(i, n);
                i.push(if row == 4 { " <<= 1" } else { " >>= 1" });
            } else {
                i.push(TURNS[row]).push("(");
                place.push(i, n);
                i.push(")");
            }
        }
        1 => {
            i.writes = u16::from(ALL & !C);
            i.push(if live & u16::from(ALL & !C & !Z) != 0 { "TEST_BIT(" } else { "Z = !BIT(" });
            place.push(i, n);
            i.push(", ").push(&bit).push(")");
        }
        which => {
            i.push(if which == 2 { "CLEAR_BIT(" } else { "SET_BIT(" });
            place.push(i, n);
            i.push(", ").push(&bit).push(")");
        }
    }
}

/// The instructions behind `ED`.
fn extended(bytes: &[u8], live: u16) -> Option<Insn> {
    let opcode = *bytes.get(1)?;
    let word = opcode & 0xc7 == 0x43;
    let mut i = Insn { len: if word { 4 } else { 2 }, ..Insn::default() };
    if bytes.len() < i.len {
        return None;
    }
    let row = usize::from(opcode >> 3 & 7);
    let pair = ["BC", "DE", "HL", "SP"][row >> 1];
    let loud = |mask: u8| live & u16::from(mask) != 0;
    match opcode {
        0x40..=0x7f => match opcode & 7 {
            0 => {
                i.writes = u16::from(ALL & !C);
                i.tells = Some(REGISTERS[row]).filter(|_| row != 6);
                match (row, loud(ALL & !C)) {
                    (6, _) => i.push("IN_FLAGS()"),
                    (_, true) => i.push("IN_TO(").push(REGISTERS[row]).push(")"),
                    _ => i.push(REGISTERS[row]).push(" = IN(C)"),
                };
            }
            1 => _ = i.push("OUT(C, ").push(if row == 6 { "0" } else { REGISTERS[row] }).push(")"),
            2 => {
                i.push(if row & 1 == 0 { "SBC_HL(" } else { "ADC_HL(" }).push(pair).push(")");
                (i.reads, i.writes) = (u16::from(C), u16::from(ALL));
            }
            3 => {
                let at = u32::from(bytes[2]) | u32::from(bytes[3]) << 8;
                if row & 1 == 0 {
                    i.push("U16(").hex(at, 4, put::le16, 2);
                    i.push(") = ").push(pair);
                } else {
                    i.push(pair).push(" = U16(").hex(at, 4, put::le16, 2);
                    i.push(")");
                }
            }
            4 => {
                i.push(if loud(ALL) { "NEG()" } else { "A = -A" });
                i.writes = u16::from(ALL);
                i.tells = Some("A");
            }
            5 => {
                i.push(if row == 1 { "RETURN_IRQ()" } else { "RETURN_NMI()" });
                i.flow = Flow::Back;
            }
            6 => _ = i.push(["IM(0)", "IM(0)", "IM(1)", "IM(2)"][row & 3]),
            _ => match row {
                0 => _ = i.push("I = A"),
                1 => _ = i.push("R = A"),
                2 | 3 => {
                    i.push(if row == 2 { "LOAD_I()" } else { "LOAD_R()" });
                    i.writes = u16::from(ALL & !C);
                    i.tells = Some("A");
                }
                4 | 5 => {
                    i.push(if row == 4 { "RRD()" } else { "RLD()" });
                    i.writes = u16::from(ALL & !C);
                    i.tells = Some("A");
                }
                _ => return None,
            },
        },
        0xa0..=0xbf if opcode & 4 == 0 => {
            i.push(BLOCKS[row & 3][usize::from(opcode & 3)]).push("()");
            i.writes = u16::from(match opcode & 3 {
                0 => H | P | N,
                1 => ALL & !C,
                _ => S | Z | N,
            });
        }
        _ => return None,
    }
    Some(i)
}

impl Isa for Z80 {
    fn name(&self) -> &'static str {
        "z80"
    }

    fn header(&self) -> &'static str {
        concat!(include_str!("code/pairs.h"), "\n", include_str!("code/z80.h"))
    }

    fn read(&self, bytes: &[u8], at: u32, _: u8, live: u16) -> Option<Insn> {
        let first = *bytes.first()?;
        if first == 0xed {
            return extended(bytes, live);
        }
        let mut i = Insn::default();
        let index = match first {
            0xdd => 1,
            0xfd => 2,
            _ => 0,
        };
        let p = usize::from(index > 0);
        let opcode = if index > 0 {
            let next = bytes.get(1).copied().unwrap_or(0);
            if !indexed(next) {
                // The prefix does nothing to it.
                i.push(if index == 1 { "NOP_IX()" } else { "NOP_IY()" });
                (i.len, i.odd) = (1, true);
                return Some(i);
            }
            next
        } else {
            first
        };
        let memory = index > 0 && in_memory(opcode);
        i.len = p + length(opcode) + usize::from(memory) + usize::from(index > 0 && opcode == 0xcb);
        if bytes.len() < i.len {
            return None;
        }
        let place = Place { index, away: (if index > 0 { bytes.get(2).copied().unwrap_or(0) as i8 } else { 0 }, 2), memory };
        if opcode == 0xcb {
            let last = bytes[i.len - 1];
            shift(&mut i, last, &place, live);
            return Some(i);
        }
        let byte = |n: usize| u32::from(bytes[p + n]);
        let word = || byte(1) | byte(2) << 8;
        let (row, column) = (usize::from(opcode >> 3 & 7), usize::from(opcode & 7));
        let hl = INDEXES[index];
        let pair = ["BC", "DE", hl, "SP"][usize::from(opcode >> 4 & 3)];
        let loud = |mask: u8| live & u16::from(mask) != 0;
        let all = u16::from(ALL);
        let to = |i: &mut Insn, flow: Flow, target: u32, hole: Hole| {
            i.flow = flow;
            i.target = Some(target);
            i.holes.push(hole);
        };
        let under = |i: &mut Insn, cond: usize| {
            i.cond = Some(CONDITIONS[cond].0.to_owned());
            i.reads = u16::from(CONDITIONS[cond].1);
        };
        match opcode {
            0x00 => _ = i.push("NOP()"),
            0x08 => {
                i.push("SWAP_AF()");
                (i.reads, i.writes) = (all, all);
            }
            0x10 | 0x18 | 0x20 | 0x28 | 0x30 | 0x38 => {
                match opcode {
                    0x10 => i.cond = Some("--B != 0".to_owned()),
                    0x18 => {}
                    _ => under(&mut i, row & 3),
                }
                let target = at.wrapping_add(2).wrapping_add(bytes[1] as i8 as u32) & 0xffff;
                to(&mut i, Flow::Goto, target, Hole { put: put::rel8, at: 1 });
            }
            0x01 | 0x11 | 0x21 | 0x31 => i.push(pair).push(" = ").hex(word(), 4, put::le16, p + 1),
            0x09 | 0x19 | 0x29 | 0x39 => {
                i.writes = u16::from(N | H | C);
                if loud(N | H | C) {
                    i.push("ADD_").push(hl).push("(").push(pair).push(")");
                } else {
                    i.push(hl).push(" += ").push(pair);
                }
            }
            0x02 => _ = i.push("U8(BC) = A"),
            0x12 => _ = i.push("U8(DE) = A"),
            0x0a => _ = i.push("A = U8(BC)"),
            0x1a => _ = i.push("A = U8(DE)"),
            0x22 | 0x32 => {
                i.push(if opcode == 0x22 { "U16(" } else { "U8(" }).hex(word(), 4, put::le16, p + 1);
                i.push(") = ").push(if opcode == 0x22 { hl } else { "A" });
            }
            0x2a | 0x3a => {
                i.push(if opcode == 0x2a { hl } else { "A" }).push(if opcode == 0x2a { " = U16(" } else { " = U8(" });
                i.hex(word(), 4, put::le16, p + 1);
                i.push(")");
            }
            0x03 | 0x13 | 0x23 | 0x33 => _ = i.push(pair).push("++"),
            0x0b | 0x1b | 0x2b | 0x3b => _ = i.push(pair).push("--"),
            0x07 | 0x0f | 0x17 | 0x1f => {
                i.push(["RLCA()", "RRCA()", "RLA()", "RRA()"][row]);
                i.reads = if row > 1 { u16::from(C) } else { 0 };
                i.writes = u16::from(H | N | C);
            }
            0x27 => {
                i.push("DAA()");
                i.reads = u16::from(N | H | C);
                i.writes = u16::from(ALL & !N);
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
                place.push(&mut i, row);
                let at = p + 1 + usize::from(memory);
                i.push(" = ").hex(u32::from(bytes[at]), 2, put::u8, at);
            }
            0x00..=0x3f => {
                let up = column == 4;
                i.writes = u16::from(ALL & !C);
                i.tells = place.told(row);
                if loud(ALL & !C) {
                    i.push(if up { "INC(" } else { "DEC(" });
                    place.push(&mut i, row);
                    i.push(")");
                } else {
                    place.push(&mut i, row);
                    i.push(if up { "++" } else { "--" });
                }
            }
            0x76 => _ = i.push("HALT()"),
            0x40..=0x7f => {
                place.push(&mut i, row);
                i.push(" = ");
                place.push(&mut i, column);
            }
            0x80..=0xbf => sum(&mut i, row, loud(ALL), [C, ALL], &|i| place.push(i, column)),
            0xc9 => {
                i.flow = Flow::Back;
                i.push("return");
            }
            0xc3 | 0xcd => to(&mut i, if opcode == 0xc3 { Flow::Goto } else { Flow::Call }, word(), Hole { put: put::le16, at: 1 }),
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
            0xd3 => {
                i.push("OUT(").hex(byte(1), 2, put::u8, 1);
                i.push(", A)");
            }
            0xdb => {
                i.push("A = IN(").hex(byte(1), 2, put::u8, 1);
                i.push(")");
            }
            0xd9 => _ = i.push("EXX()"),
            0xe3 => _ = i.push("SWAP_TOP(").push(hl).push(")"),
            0xe9 => {
                i.push("JUMP_TO(").push(hl).push(")");
                i.flow = Flow::Out;
            }
            0xeb => _ = i.push("SWAP(DE, HL)"),
            0xf3 => _ = i.push("DI()"),
            0xfb => _ = i.push("EI()"),
            0xf9 => _ = i.push("SP = ").push(hl),
            _ => match column {
                0 => {
                    under(&mut i, row);
                    i.flow = Flow::Back;
                    i.push("return");
                }
                2 | 4 => {
                    under(&mut i, row);
                    to(&mut i, if column == 2 { Flow::Goto } else { Flow::Call }, word(), Hole { put: put::le16, at: 1 });
                }
                6 => sum(&mut i, row, loud(ALL), [C, ALL], &|i| i.hex(byte(1), 2, put::u8, 1)),
                7 => {
                    to(&mut i, Flow::Call, u32::from(opcode & 0x38), Hole { put: restart, at: 0 });
                    // Empty ROM is full of this one.
                    i.odd = opcode == 0xff;
                }
                _ => return None,
            },
        }
        Some(i)
    }

    fn shapes(&self) -> Vec<(Vec<u8>, u8)> {
        let mut all: Vec<Vec<u8>> = (0..=255u8).filter(|op| !matches!(op, 0xcb | 0xdd | 0xed | 0xfd)).map(|op| vec![op, 0, 0]).collect();
        all.extend((0..=255u8).map(|op| vec![0xcb, op]));
        all.extend((0..=255u8).map(|op| vec![0xed, op, 0, 0]));
        for prefix in [0xdd, 0xfd] {
            all.push(vec![prefix, 0]);
            for op in (0..=255u8).filter(|op| indexed(*op) && *op != 0xcb) {
                all.push(vec![prefix, op, 0, 0]);
                if in_memory(op) {
                    all.push(vec![prefix, op, 0xff, 0]);
                }
            }
            for op in 0..=255u8 {
                all.push(vec![prefix, 0xcb, 0, op]);
                all.push(vec![prefix, 0xcb, 0xff, op]);
            }
        }
        // An assembler takes the shift without a second register.
        all.sort_by_key(|b| b.len() == 4 && b[1] == 0xcb && b[3] & 7 != 6);
        all.into_iter().map(|b| (b, 0)).collect()
    }

    fn lives(&self) -> &'static [u16] {
        &[0, (Z | C) as u16, 0xffff]
    }

    fn flags(&self) -> u16 {
        u16::from(ALL)
    }

    fn zero_sign(&self) -> u16 {
        u16::from(Z | S)
    }

    fn tellers(&self) -> &'static [&'static str] {
        &["A", "B", "C", "D", "E", "H", "L"]
    }

    fn told(&self) -> &'static [(&'static str, &'static str)] {
        &[("Z", "R == 0"), ("!Z", "R != 0"), ("S", "S8(R) < 0"), ("!S", "S8(R) >= 0")]
    }

    fn test(&self, register: &str) -> Option<String> {
        (register == "A").then(|| "CMP(A, 0x00)".to_owned())
    }

    fn compares(&self) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
        &[("CMP", &[("Z", "=="), ("!Z", "!="), ("CY", "<"), ("!CY", ">=")])]
    }

    fn contraries(&self) -> &'static [(&'static str, &'static str)] {
        &[("--B != 0", "--B == 0")]
    }

    fn nop(&self) -> &'static [u8] {
        &[0]
    }
}

/// What the processor is wired to.
pub trait Bus {
    /// A byte of an instruction.
    fn fetch(&mut self, at: u16) -> u8 {
        self.read(at)
    }
    fn read(&mut self, at: u16) -> u8;
    fn write(&mut self, at: u16, value: u8);
    fn input(&mut self, port: u16) -> u8;
    fn output(&mut self, port: u16, value: u8);
    /// Whether the line of the interrupt that can be shut off is held.
    fn asked(&mut self) -> bool;
    /// Whether the other one was asked for since the last call.
    fn urgent(&mut self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Core {
    pub a: u8,
    pub f: u8,
    /// `B`, `C`, `D`, `E`, `H` and `L`.
    pub r: [u8; 6],
    /// The other set: `A`, the flags and the six.
    pub other: [u8; 8],
    /// `IX` and `IY`.
    pub index: [u16; 2],
    pub sp: u16,
    pub pc: u16,
    pub i: u8,
    pub refresh: u8,
    pub enabled: bool,
    /// What the interrupt that cannot be shut off leaves for its return.
    pub before: bool,
    pub how: u8,
    /// No interrupt right behind `EI`.
    pub held: bool,
    pub halted: bool,
    /// The clocks of this step.
    pub clocks: u32,
}

fn parity(v: u8) -> u8 {
    if v.count_ones() & 1 == 0 { P } else { 0 }
}

fn sign_zero(v: u8) -> u8 {
    v & S | if v == 0 { Z } else { 0 }
}

impl Core {
    fn fetch(&mut self, bus: &mut dyn Bus) -> u8 {
        let value = bus.fetch(self.pc);
        self.pc = self.pc.wrapping_add(1);
        self.clocks += 3;
        value
    }

    fn opcode(&mut self, bus: &mut dyn Bus) -> u8 {
        self.clocks += 1;
        self.refresh = self.refresh & 0x80 | self.refresh.wrapping_add(1) & 0x7f;
        self.fetch(bus)
    }

    fn word(&mut self, bus: &mut dyn Bus) -> u16 {
        let low = self.fetch(bus);
        u16::from_le_bytes([low, self.fetch(bus)])
    }

    fn read(&mut self, bus: &mut dyn Bus, at: u16) -> u8 {
        self.clocks += 3;
        bus.read(at)
    }

    fn write(&mut self, bus: &mut dyn Bus, at: u16, value: u8) {
        self.clocks += 3;
        bus.write(at, value);
    }

    fn read_word(&mut self, bus: &mut dyn Bus, at: u16) -> u16 {
        let low = self.read(bus, at);
        u16::from_le_bytes([low, self.read(bus, at.wrapping_add(1))])
    }

    fn write_word(&mut self, bus: &mut dyn Bus, at: u16, value: u16) {
        let [low, high] = value.to_le_bytes();
        self.write(bus, at, low);
        self.write(bus, at.wrapping_add(1), high);
    }

    /// `BC`, `DE` or `HL`.
    pub fn pair(&self, n: usize) -> u16 {
        u16::from_be_bytes([self.r[2 * n], self.r[2 * n + 1]])
    }

    pub fn set_pair(&mut self, n: usize, value: u16) {
        self.r[2 * n..2 * n + 2].copy_from_slice(&value.to_be_bytes());
    }

    fn hl(&self, index: usize) -> u16 {
        if index == 0 { self.pair(2) } else { self.index[index - 1] }
    }

    fn set_hl(&mut self, index: usize, value: u16) {
        if index == 0 {
            self.set_pair(2, value);
        } else {
            self.index[index - 1] = value;
        }
    }

    fn wide(&self, n: usize, index: usize) -> u16 {
        match n {
            2 => self.hl(index),
            3 => self.sp,
            _ => self.pair(n),
        }
    }

    fn set_wide(&mut self, n: usize, index: usize, value: u16) {
        match n {
            2 => self.set_hl(index, value),
            3 => self.sp = value,
            _ => self.set_pair(n, value),
        }
    }

    /// A register that is none in memory.
    fn get(&self, n: usize, index: usize) -> u8 {
        match n {
            7 => self.a,
            4 | 5 if index > 0 => self.index[index - 1].to_be_bytes()[n - 4],
            _ => self.r[n],
        }
    }

    fn set(&mut self, n: usize, index: usize, value: u8) {
        match n {
            7 => self.a = value,
            4 | 5 if index > 0 => {
                let mut both = self.index[index - 1].to_be_bytes();
                both[n - 4] = value;
                self.index[index - 1] = u16::from_be_bytes(both);
            }
            _ => self.r[n] = value,
        }
    }

    fn push(&mut self, bus: &mut dyn Bus, value: u16) {
        let [low, high] = value.to_le_bytes();
        self.sp = self.sp.wrapping_sub(1);
        self.write(bus, self.sp, high);
        self.sp = self.sp.wrapping_sub(1);
        self.write(bus, self.sp, low);
    }

    fn pop(&mut self, bus: &mut dyn Bus) -> u16 {
        let value = self.read_word(bus, self.sp);
        self.sp = self.sp.wrapping_add(2);
        value
    }

    fn sum(&mut self, which: usize, v: u8) {
        let a = self.a;
        let carry = if matches!(which, 1 | 3) { self.f & C } else { 0 };
        match which {
            0 | 1 => {
                let all = u16::from(a) + u16::from(v) + u16::from(carry);
                let r = all as u8;
                self.f = sign_zero(r) | (a ^ v ^ r) & H | ((a ^ r) & (v ^ r)) >> 7 << 2 | (all >> 8) as u8;
                self.a = r;
            }
            2 | 3 | 7 => {
                let all = u16::from(a).wrapping_sub(u16::from(v)).wrapping_sub(u16::from(carry));
                let r = all as u8;
                self.f = sign_zero(r) | (a ^ v ^ r) & H | ((a ^ v) & (a ^ r)) >> 7 << 2 | N | (all >> 8) as u8 & C;
                if which != 7 {
                    self.a = r;
                }
            }
            _ => {
                self.a = match which {
                    4 => a & v,
                    5 => a ^ v,
                    _ => a | v,
                };
                self.f = sign_zero(self.a) | parity(self.a) | if which == 4 { H } else { 0 };
            }
        }
    }

    fn turn(&mut self, which: usize, v: u8) -> u8 {
        let carry = self.f & C;
        let (out, bit) = match which {
            0 => (v.rotate_left(1), v >> 7),
            1 => (v.rotate_right(1), v & 1),
            2 => (v << 1 | carry, v >> 7),
            3 => (v >> 1 | carry << 7, v & 1),
            4 => (v << 1, v >> 7),
            5 => ((v as i8 >> 1) as u8, v & 1),
            6 => (v << 1 | 1, v >> 7),
            _ => (v >> 1, v & 1),
        };
        self.f = sign_zero(out) | parity(out) | bit;
        out
    }

    fn step_by_one(&mut self, old: u8, up: bool) -> u8 {
        let new = if up { old.wrapping_add(1) } else { old.wrapping_sub(1) };
        let over = old == if up { 0x7f } else { 0x80 };
        let half = old & 15 == if up { 15 } else { 0 };
        self.f = self.f & C | sign_zero(new) | u8::from(half) << 4 | u8::from(over) << 2 | u8::from(!up) << 1;
        new
    }

    fn condition(&self, which: usize) -> bool {
        (self.f & CONDITIONS[which].1 != 0) == (which & 1 != 0)
    }

    fn decimal(&mut self) {
        let a = self.a;
        let (n, mut carry) = (self.f & N != 0, self.f & C != 0);
        let mut by = 0;
        if self.f & H != 0 || a & 15 > 9 {
            by = 6;
        }
        if carry || a > 0x99 {
            by |= 0x60;
            carry = true;
        }
        let half = if n { self.f & H != 0 && a & 15 < 6 } else { a & 15 > 9 };
        self.a = if n { a.wrapping_sub(by) } else { a.wrapping_add(by) };
        self.f = sign_zero(self.a) | parity(self.a) | u8::from(half) << 4 | u8::from(n) << 1 | u8::from(carry);
    }

    /// Takes an interrupt that is due, or runs an instruction; gives the clocks it took.
    pub fn step(&mut self, bus: &mut dyn Bus) -> u32 {
        self.clocks = 0;
        let held = std::mem::take(&mut self.held);
        if bus.urgent() {
            self.before = self.enabled;
            self.enabled = false;
            self.halted = false;
            self.clocks += 5;
            self.push(bus, self.pc);
            self.pc = 0x66;
            return self.clocks;
        }
        if self.enabled && !held && bus.asked() {
            (self.enabled, self.before, self.halted) = (false, false, false);
            self.clocks += 7;
            self.push(bus, self.pc);
            self.pc = if self.how == 2 { self.read_word(bus, u16::from(self.i) << 8 | 0xff) } else { 0x38 };
            return self.clocks;
        }
        if self.halted {
            return 4;
        }
        let mut opcode = self.opcode(bus);
        let mut index = 0;
        if opcode == 0xdd || opcode == 0xfd {
            index = if opcode == 0xdd { 1 } else { 2 };
            let next = bus.fetch(self.pc);
            if !indexed(next) {
                self.held = true;
                return self.clocks;
            }
            opcode = self.opcode(bus);
        }
        match opcode {
            0xed => self.extended(bus),
            0xcb => self.shifts(bus, index),
            _ => self.plain(bus, opcode, index),
        }
        self.clocks
    }

    /// Where the operand in memory is.
    fn place(&mut self, bus: &mut dyn Bus, index: usize, wait: u32) -> u16 {
        if index == 0 {
            return self.pair(2);
        }
        let away = self.fetch(bus) as i8;
        self.clocks += wait;
        self.index[index - 1].wrapping_add(away as u16)
    }

    fn shifts(&mut self, bus: &mut dyn Bus, index: usize) {
        let at = self.place(bus, index, 0);
        let opcode = if index == 0 {
            self.opcode(bus)
        } else {
            self.clocks += 2;
            self.fetch(bus)
        };
        let (row, column) = (usize::from(opcode >> 3 & 7), usize::from(opcode & 7));
        let memory = index > 0 || column == 6;
        let value = if memory {
            self.clocks += 1;
            self.read(bus, at)
        } else {
            self.get(column, 0)
        };
        let new = match opcode >> 6 {
            0 => self.turn(row, value),
            1 => {
                let bit = value & 1 << row;
                self.f = self.f & C | H | bit & S | if bit == 0 { Z | P } else { 0 };
                return;
            }
            2 => value & !(1 << row),
            _ => value | 1 << row,
        };
        if memory {
            self.write(bus, at, new);
        }
        if column != 6 {
            self.set(column, 0, new);
        }
    }

    fn extended(&mut self, bus: &mut dyn Bus) {
        let opcode = self.opcode(bus);
        let row = usize::from(opcode >> 3 & 7);
        match opcode {
            0x40..=0x7f => match opcode & 7 {
                0 => {
                    self.clocks += 4;
                    let value = bus.input(self.pair(0));
                    if row != 6 {
                        self.set(row, 0, value);
                    }
                    self.f = self.f & C | sign_zero(value) | parity(value);
                }
                1 => {
                    self.clocks += 4;
                    let value = if row == 6 { 0 } else { self.get(row, 0) };
                    bus.output(self.pair(0), value);
                }
                2 => {
                    self.clocks += 7;
                    let (a, b) = (self.pair(2), self.wide(row >> 1, 0));
                    let carry = u32::from(self.f & C);
                    let minus = row & 1 == 0;
                    let all = if minus {
                        u32::from(a).wrapping_sub(u32::from(b)).wrapping_sub(carry)
                    } else {
                        u32::from(a) + u32::from(b) + carry
                    };
                    let r = all as u16;
                    let over = if minus { (a ^ b) & (a ^ r) } else { (a ^ r) & (b ^ r) };
                    self.f = (r >> 8) as u8 & S
                        | if r == 0 { Z } else { 0 }
                        | ((a ^ b ^ r) >> 8) as u8 & H
                        | (over >> 15 << 2) as u8
                        | u8::from(minus) << 1
                        | (all >> 16) as u8 & C;
                    self.set_pair(2, r);
                }
                3 => {
                    let at = self.word(bus);
                    if row & 1 == 0 {
                        self.write_word(bus, at, self.wide(row >> 1, 0));
                    } else {
                        let value = self.read_word(bus, at);
                        self.set_wide(row >> 1, 0, value);
                    }
                }
                4 => {
                    let a = std::mem::take(&mut self.a);
                    self.sum(2, a);
                }
                5 => {
                    self.pc = self.pop(bus);
                    self.enabled = self.before;
                }
                6 => self.how = [0, 0, 1, 2][row & 3],
                _ => match row {
                    0 | 1 => {
                        self.clocks += 1;
                        *if row == 0 { &mut self.i } else { &mut self.refresh } = self.a;
                    }
                    2 | 3 => {
                        self.clocks += 1;
                        self.a = if row == 2 { self.i } else { self.refresh };
                        self.f = self.f & C | sign_zero(self.a) | u8::from(self.before) << 2;
                    }
                    4 | 5 => {
                        self.clocks += 4;
                        let at = self.pair(2);
                        let (a, v) = (self.a, self.read(bus, at));
                        let (new, low) = if row == 4 { (a << 4 | v >> 4, v & 15) } else { (v << 4 | a & 15, v >> 4) };
                        self.write(bus, at, new);
                        self.a = a & 0xf0 | low;
                        self.f = self.f & C | sign_zero(self.a) | parity(self.a);
                    }
                    _ => {}
                },
            },
            0xa0..=0xbf if opcode & 4 == 0 => self.block(bus, opcode),
            _ => {}
        }
    }

    fn block(&mut self, bus: &mut dyn Bus, opcode: u8) {
        let by = if opcode & 8 == 0 { 1 } else { 0xffff };
        let hl = self.pair(2);
        let again = match opcode & 3 {
            0 => {
                let value = self.read(bus, hl);
                let de = self.pair(1);
                self.write(bus, de, value);
                self.clocks += 2;
                self.set_pair(1, de.wrapping_add(by));
                let left = self.pair(0).wrapping_sub(1);
                self.set_pair(0, left);
                self.f = self.f & (S | Z | C) | if left == 0 { 0 } else { P };
                left != 0
            }
            1 => {
                let value = self.read(bus, hl);
                self.clocks += 5;
                let left = self.pair(0).wrapping_sub(1);
                self.set_pair(0, left);
                let r = self.a.wrapping_sub(value);
                self.f = self.f & C | sign_zero(r) | (self.a ^ value ^ r) & H | N | if left == 0 { 0 } else { P };
                left != 0 && r != 0
            }
            which => {
                self.clocks += 5;
                if which == 2 {
                    let value = bus.input(self.pair(0));
                    self.write(bus, hl, value);
                    self.r[0] = self.r[0].wrapping_sub(1);
                } else {
                    let value = self.read(bus, hl);
                    self.r[0] = self.r[0].wrapping_sub(1);
                    bus.output(self.pair(0), value);
                }
                self.f = self.f & (H | P | C) | sign_zero(self.r[0]) | N;
                self.r[0] != 0
            }
        };
        self.set_pair(2, hl.wrapping_add(by));
        if opcode & 0x10 != 0 && again {
            self.clocks += 5;
            self.pc = self.pc.wrapping_sub(2);
        }
    }

    fn plain(&mut self, bus: &mut dyn Bus, opcode: u8, index: usize) {
        let (row, column) = (usize::from(opcode >> 3 & 7), usize::from(opcode & 7));
        let wide = usize::from(opcode >> 4 & 3);
        match opcode {
            0x00 => {}
            0x08 => {
                std::mem::swap(&mut self.a, &mut self.other[0]);
                std::mem::swap(&mut self.f, &mut self.other[1]);
            }
            0x10 | 0x18 | 0x20 | 0x28 | 0x30 | 0x38 => {
                let taken = match opcode {
                    0x10 => {
                        self.clocks += 1;
                        self.r[0] = self.r[0].wrapping_sub(1);
                        self.r[0] != 0
                    }
                    0x18 => true,
                    _ => self.condition(row & 3),
                };
                let away = self.fetch(bus);
                if taken {
                    self.clocks += 5;
                    self.pc = self.pc.wrapping_add(away as i8 as u16);
                }
            }
            0x01 | 0x11 | 0x21 | 0x31 => {
                let value = self.word(bus);
                self.set_wide(wide, index, value);
            }
            0x09 | 0x19 | 0x29 | 0x39 => {
                self.clocks += 7;
                let (a, b) = (self.hl(index), self.wide(wide, index));
                let (all, over) = a.overflowing_add(b);
                self.set_hl(index, all);
                self.f = self.f & (S | Z | P) | ((a ^ b ^ all) >> 8) as u8 & H | u8::from(over);
            }
            0x02 | 0x12 => self.write(bus, self.pair(wide), self.a),
            0x0a | 0x1a => self.a = self.read(bus, self.pair(wide)),
            0x22 => {
                let at = self.word(bus);
                self.write_word(bus, at, self.hl(index));
            }
            0x2a => {
                let at = self.word(bus);
                let value = self.read_word(bus, at);
                self.set_hl(index, value);
            }
            0x32 => {
                let at = self.word(bus);
                self.write(bus, at, self.a);
            }
            0x3a => {
                let at = self.word(bus);
                self.a = self.read(bus, at);
            }
            0x03 | 0x13 | 0x23 | 0x33 | 0x0b | 0x1b | 0x2b | 0x3b => {
                self.clocks += 2;
                let by = if opcode & 8 == 0 { 1 } else { 0xffff };
                self.set_wide(wide, index, self.wide(wide, index).wrapping_add(by));
            }
            0x07 | 0x0f | 0x17 | 0x1f => {
                let kept = self.f & (S | Z | P);
                self.a = self.turn(row, self.a);
                self.f = self.f & C | kept;
            }
            0x27 => self.decimal(),
            0x2f => {
                self.a = !self.a;
                self.f |= N | H;
            }
            0x37 => self.f = self.f & (S | Z | P) | C,
            0x3f => self.f = self.f & (S | Z | P) | (self.f & C) << 4 | self.f & C ^ C,
            0x36 => {
                let at = self.place(bus, index, 2);
                let value = self.fetch(bus);
                self.write(bus, at, value);
            }
            0x34 | 0x35 => {
                let at = self.place(bus, index, 5);
                let old = self.read(bus, at);
                self.clocks += 1;
                let new = self.step_by_one(old, opcode == 0x34);
                self.write(bus, at, new);
            }
            0x00..=0x3f if column == 6 => {
                let value = self.fetch(bus);
                self.set(row, index, value);
            }
            0x00..=0x3f => {
                let new = self.step_by_one(self.get(row, index), column == 4);
                self.set(row, index, new);
            }
            0x76 => self.halted = true,
            0x40..=0x7f if row == 6 => {
                let at = self.place(bus, index, 5);
                self.write(bus, at, self.get(column, 0));
            }
            0x40..=0x7f if column == 6 => {
                let at = self.place(bus, index, 5);
                let value = self.read(bus, at);
                self.set(row, 0, value);
            }
            0x40..=0x7f => self.set(row, index, self.get(column, index)),
            0x80..=0xbf => {
                let value = if column == 6 {
                    let at = self.place(bus, index, 5);
                    self.read(bus, at)
                } else {
                    self.get(column, index)
                };
                self.sum(row, value);
            }
            0xc9 => self.pc = self.pop(bus),
            0xc3 => self.pc = self.word(bus),
            0xcd => {
                let to = self.word(bus);
                self.clocks += 1;
                self.push(bus, self.pc);
                self.pc = to;
            }
            0xc1 | 0xd1 | 0xe1 => {
                let value = self.pop(bus);
                self.set_wide(wide, index, value);
            }
            0xf1 => {
                let [f, a] = self.pop(bus).to_le_bytes();
                (self.a, self.f) = (a, f & ALL);
            }
            0xc5 | 0xd5 | 0xe5 => {
                self.clocks += 1;
                self.push(bus, self.wide(wide, index));
            }
            0xf5 => {
                self.clocks += 1;
                self.push(bus, u16::from_be_bytes([self.a, self.f]));
            }
            0xd3 => {
                let port = u16::from_be_bytes([self.a, self.fetch(bus)]);
                self.clocks += 4;
                bus.output(port, self.a);
            }
            0xdb => {
                let port = u16::from_be_bytes([self.a, self.fetch(bus)]);
                self.clocks += 4;
                self.a = bus.input(port);
            }
            0xd9 => self.r.iter_mut().zip(&mut self.other[2..]).for_each(|(a, b)| std::mem::swap(a, b)),
            0xe3 => {
                let value = self.read_word(bus, self.sp);
                self.write_word(bus, self.sp, self.hl(index));
                self.clocks += 3;
                self.set_hl(index, value);
            }
            0xe9 => self.pc = self.hl(index),
            0xeb => {
                let (de, hl) = (self.pair(1), self.pair(2));
                self.set_pair(1, hl);
                self.set_pair(2, de);
            }
            0xf3 => (self.enabled, self.before) = (false, false),
            0xfb => (self.enabled, self.before, self.held) = (true, true, true),
            0xf9 => {
                self.clocks += 2;
                self.sp = self.hl(index);
            }
            _ => match column {
                0 => {
                    self.clocks += 1;
                    if self.condition(row) {
                        self.pc = self.pop(bus);
                    }
                }
                2 => {
                    let to = self.word(bus);
                    if self.condition(row) {
                        self.pc = to;
                    }
                }
                4 => {
                    let to = self.word(bus);
                    if self.condition(row) {
                        self.clocks += 1;
                        self.push(bus, self.pc);
                        self.pc = to;
                    }
                }
                6 => {
                    let value = self.fetch(bus);
                    self.sum(row, value);
                }
                _ => {
                    self.clocks += 1;
                    self.push(bus, self.pc);
                    self.pc = u16::from(opcode & 0x38);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_instruction_reads_back() {
        let table = table();
        for (bytes, _) in Z80.shapes() {
            for live in Z80.lives() {
                let Some(insn) = table.isa.read(&bytes, 0x4000, 0, *live) else { continue };
                let made = table.make("", insn.flow, insn.cond.as_deref(), &insn.text, insn.target, 0x4000);
                assert!(made.iter().any(|m| m.bytes == bytes[..insn.len]), "{bytes:02x?} {insn:?} {made:?}");
            }
        }
    }

    struct Memory([u8; 256]);

    impl Bus for Memory {
        fn read(&mut self, at: u16) -> u8 {
            self.0[usize::from(at as u8)]
        }

        fn write(&mut self, at: u16, value: u8) {
            self.0[usize::from(at as u8)] = value;
        }

        fn input(&mut self, _: u16) -> u8 {
            0xff
        }

        fn output(&mut self, _: u16, _: u8) {}

        fn asked(&mut self) -> bool {
            false
        }
    }

    /// The clocks its maker's book gives.
    #[test]
    fn instructions_take_their_time() {
        let cases: &[(&[u8], u32)] = &[
            (&[0x00], 4),
            (&[0x10, 0], 13),
            (&[0x18, 0], 12),
            (&[0x34], 11),
            (&[0x36, 0], 10),
            (&[0x09], 11),
            (&[0xc9], 10),
            (&[0xcd, 0, 0], 17),
            (&[0xc5], 11),
            (&[0xe3], 19),
            (&[0xd3, 0], 11),
            (&[0xcb, 0x06], 15),
            (&[0xcb, 0x46], 12),
            (&[0xdd, 0x7e, 1], 19),
            (&[0xdd, 0x36, 1, 1], 19),
            (&[0xdd, 0x34, 1], 23),
            (&[0xdd, 0xcb, 1, 0x06], 23),
            (&[0xdd, 0xcb, 1, 0x46], 20),
            (&[0xed, 0xa0], 16),
            (&[0xed, 0xb0], 21),
            (&[0xed, 0xb3], 21),
            (&[0xed, 0x4a], 15),
            (&[0xed, 0x67], 18),
            (&[0xed, 0x43, 0, 0], 20),
        ];
        for (code, clocks) in cases {
            let mut memory = Memory([0; 256]);
            memory.0[..code.len()].copy_from_slice(code);
            let mut core = Core { r: [5; 6], sp: 0x80, ..Core::default() };
            assert_eq!(core.step(&mut memory), *clocks, "{code:02x?}");
        }
    }
}
