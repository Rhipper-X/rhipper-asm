//! The SPC700, the Super Nintendo's sound processor: its statements and its interpreter.

use std::sync::LazyLock;

use crate::code::isa::{Flow, Hole, Insn, Isa, Table, put};

macro_rules! names {
    ($name:ident: $($one:ident)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        enum $name { $($one),* }
        impl $name {
            fn of(text: &str) -> Option<Self> {
                $(if text == stringify!($one) { return Some(Self::$one); })*
                None
            }
        }
    };
}

names!(Do: ADC ADDW AND AND1 ANDN ASL BBC BBS BCC BCS BEQ BMI BNE BPL BRA BRK BVC BVS CALL CBNE CLR1 CLRC CLRP CLRV CMP CMPW DAA DAS
    DBNZ DEC DECW DI DIV EI EOR EOR1 INC INCW JMP LDW LSR MOV MOVE MOVB MUL NOP NOT1 NOTC OR OR1 ORN PCALL POP PUSH RET RETI ROL ROR
    SBC SET1 SETC SETP SLEEP STB STOP STW SUBW TCALL TCLR TSET XCN);

// What an operand is. `d` is in the direct page, `a` anywhere, `b` a bit of a place, `u` a call's
// low half.
names!(At: none A X Y SP PSW imm d dx dy a ax ay ix iy xp idx idy b rel u iax);

const ALL: &str = "
NOP|TCALL|SET1 d|BBS d rel|OR A d|OR A a|OR A ix|OR A idx|OR A imm|OR d d|OR1 b|ASL d|ASL a|PUSH PSW|TSET a|BRK
BPL rel|TCALL|CLR1 d|BBC d rel|OR A dx|OR A ax|OR A ay|OR A idy|OR d imm|OR ix iy|DECW d|ASL dx|ASL A|DEC X|CMP X a|JMP iax
CLRP|TCALL|SET1 d|BBS d rel|AND A d|AND A a|AND A ix|AND A idx|AND A imm|AND d d|ORN b|ROL d|ROL a|PUSH A|CBNE d rel|BRA rel
BMI rel|TCALL|CLR1 d|BBC d rel|AND A dx|AND A ax|AND A ay|AND A idy|AND d imm|AND ix iy|INCW d|ROL dx|ROL A|INC X|CMP X d|CALL a
SETP|TCALL|SET1 d|BBS d rel|EOR A d|EOR A a|EOR A ix|EOR A idx|EOR A imm|EOR d d|AND1 b|LSR d|LSR a|PUSH X|TCLR a|PCALL u
BVC rel|TCALL|CLR1 d|BBC d rel|EOR A dx|EOR A ax|EOR A ay|EOR A idy|EOR d imm|EOR ix iy|CMPW d|LSR dx|LSR A|MOV X A|CMP Y a|JMP a
CLRC|TCALL|SET1 d|BBS d rel|CMP A d|CMP A a|CMP A ix|CMP A idx|CMP A imm|CMP d d|ANDN b|ROR d|ROR a|PUSH Y|DBNZ d rel|RET
BVS rel|TCALL|CLR1 d|BBC d rel|CMP A dx|CMP A ax|CMP A ay|CMP A idy|CMP d imm|CMP ix iy|ADDW d|ROR dx|ROR A|MOV A X|CMP Y d|RETI
SETC|TCALL|SET1 d|BBS d rel|ADC A d|ADC A a|ADC A ix|ADC A idx|ADC A imm|ADC d d|EOR1 b|DEC d|DEC a|MOV Y imm|POP PSW|MOVE d imm
BCC rel|TCALL|CLR1 d|BBC d rel|ADC A dx|ADC A ax|ADC A ay|ADC A idy|ADC d imm|ADC ix iy|SUBW d|DEC dx|DEC A|MOV X SP|DIV|XCN
EI|TCALL|SET1 d|BBS d rel|SBC A d|SBC A a|SBC A ix|SBC A idx|SBC A imm|SBC d d|MOVB b|INC d|INC a|CMP Y imm|POP A|MOVE xp A
BCS rel|TCALL|CLR1 d|BBC d rel|SBC A dx|SBC A ax|SBC A ay|SBC A idy|SBC d imm|SBC ix iy|LDW d|INC dx|INC A|MOVE SP X|DAS|MOV A xp
DI|TCALL|SET1 d|BBS d rel|MOVE d A|MOVE a A|MOVE ix A|MOVE idx A|CMP X imm|MOVE a X|STB b|MOVE d Y|MOVE a Y|MOV X imm|POP X|MUL
BNE rel|TCALL|CLR1 d|BBC d rel|MOVE dx A|MOVE ax A|MOVE ay A|MOVE idy A|MOVE d X|MOVE dy X|STW d|MOVE dx Y|DEC Y|MOV A Y|CBNE dx rel|DAA
CLRV|TCALL|SET1 d|BBS d rel|MOV A d|MOV A a|MOV A ix|MOV A idx|MOV A imm|MOV X a|NOT1 b|MOV Y d|MOV Y a|NOTC|POP Y|SLEEP
BEQ rel|TCALL|CLR1 d|BBC d rel|MOV A dx|MOV A ax|MOV A ay|MOV A idy|MOV X d|MOV X dy|MOVE d d|MOV Y dx|INC Y|MOV Y A|DBNZ Y rel|STOP";

/// The cycles, without the two a taken branch adds.
#[rustfmt::skip]
const CYCLES: [u8; 256] = [
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 4, 6, 8, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 6, 5, 2, 2, 4, 6,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 4, 5, 2, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 6, 5, 2, 2, 3, 8,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 4, 6, 6, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 4, 5, 2, 2, 4, 3,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 4, 5, 5, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 3, 6,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 2, 4, 5, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 12, 5,
    3, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 2, 4, 4, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 3, 4,
    3, 8, 4, 5, 4, 5, 4, 7, 2, 5, 6, 4, 5, 2, 4, 9, 2, 8, 4, 5, 5, 6, 6, 7, 4, 5, 5, 5, 2, 2, 6, 3,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 4, 5, 3, 4, 3, 4, 3, 2, 8, 4, 5, 4, 5, 5, 6, 3, 4, 5, 4, 2, 2, 4, 3,
];

type Op = (Do, At, At);

fn ops() -> &'static [Op; 256] {
    static OPS: LazyLock<[Op; 256]> = LazyLock::new(|| {
        let mut ops = [(Do::NOP, At::none, At::none); 256];
        for (op, text) in ops.iter_mut().zip(ALL.trim().lines().flat_map(|l| l.split('|'))) {
            let mut words = text.trim().split(' ');
            let what = words.next().and_then(Do::of).unwrap_or(Do::NOP);
            let mut at = || words.next().and_then(At::of).unwrap_or(At::none);
            *op = (what, at(), at());
        }
        ops
    });
    &OPS
}

impl At {
    fn len(self) -> usize {
        match self {
            Self::imm | Self::d | Self::dx | Self::dy | Self::idx | Self::idy | Self::rel | Self::u => 1,
            Self::a | Self::ax | Self::ay | Self::b | Self::iax => 2,
            _ => 0,
        }
    }
}

const C: u8 = 1;
const Z: u8 = 2;
const I: u8 = 4;
const H: u8 = 8;
const B: u8 = 0x10;
const P: u8 = 0x20;
const V: u8 = 0x40;
const N: u8 = 0x80;
const TOLD: u8 = N | V | H | Z | C;

/// A bit's place: 13 bits of an address.
fn bit_place(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at] = value as u8;
    bytes[at + 1] = bytes[at + 1] & 0xe0 | (value >> 8) as u8 & 0x1f;
    value < 0x2000
}

/// An address in the last page.
fn top_page(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
    bytes[at] = value as u8;
    value >> 8 == 0xff
}

pub struct Spc700;

pub fn table() -> &'static Table {
    static TABLE: LazyLock<Table> = LazyLock::new(|| Table::new(&Spc700));
    &TABLE
}

pub fn length(opcode: u8) -> usize {
    let (_, one, two) = ops()[usize::from(opcode)];
    1 + one.len() + two.len()
}

fn operand(i: &mut Insn, at: At, bytes: &[u8], first: usize) {
    let byte = || u32::from(bytes[first]);
    let word = || u32::from(u16::from_le_bytes([bytes[first], bytes[first + 1]]));
    let mut around = |before: &str, after: &str| {
        i.push(before);
        if matches!(at, At::a | At::ax | At::ay) {
            i.hex(word(), 4, put::le16, first);
        } else {
            i.hex(byte(), 2, put::u8, first);
        }
        i.push(after);
    };
    match at {
        At::imm => around("", ""),
        At::d => around("D8(", ")"),
        At::dx => around("D8(", " + X)"),
        At::dy => around("D8(", " + Y)"),
        At::a => around("U8(", ")"),
        At::ax => around("U8(", " + X)"),
        At::ay => around("U8(", " + Y)"),
        At::idx => around("U8(P16(", " + X))"),
        At::idy => around("U8(P16(", ") + Y)"),
        At::ix => _ = i.push("D8(X)"),
        At::iy => _ = i.push("D8(Y)"),
        At::xp => _ = i.push("D8(X++)"),
        At::A => _ = i.push("A"),
        At::X => _ = i.push("X"),
        At::Y => _ = i.push("Y"),
        At::SP => _ = i.push("SP"),
        At::PSW => _ = i.push("FLAGS()"),
        At::none | At::b | At::rel | At::u | At::iax => {}
    }
}

impl Isa for Spc700 {
    fn name(&self) -> &'static str {
        "spc700"
    }

    fn header(&self) -> &'static str {
        include_str!("code/spc700.h")
    }

    fn read(&self, bytes: &[u8], at: u32, _: u8, live: u16) -> Option<Insn> {
        let opcode = *bytes.first()?;
        let (what, to, from) = ops()[usize::from(opcode)];
        let len = length(opcode);
        if bytes.len() < len {
            return None;
        }
        let mut i = Insn { len, ..Insn::default() };
        let loud = |mask: u8| live & u16::from(mask) != 0;
        let nz = u16::from(N | Z);
        let all = u16::from(TOLD);
        // Of two operands the second is first in the instruction.
        let first = |i: &mut Insn| operand(i, to, bytes, 1 + from.len());
        let second = |i: &mut Insn| operand(i, from, bytes, 1);
        let register = match to {
            At::A => Some("A"),
            At::X => Some("X"),
            At::Y => Some("Y"),
            _ => None,
        };
        let bit = (opcode >> 5).to_string();
        let branch = |i: &mut Insn, cond: &str, flag: u8| {
            i.flow = Flow::Goto;
            i.cond = (!cond.is_empty()).then(|| cond.to_owned());
            i.reads = u16::from(flag);
            i.target = Some(at.wrapping_add(len as u32).wrapping_add(bytes[len - 1] as i8 as u32) & 0xffff);
            i.holes.push(Hole { put: put::rel8, at: len - 1 });
        };
        let call = |i: &mut Insn, name: &str| {
            i.push(name).push("(");
            first(i);
            i.push(")");
        };
        match what {
            Do::NOP => _ = i.push("NOP()"),
            Do::MOV => {
                first(&mut i);
                i.push(if loud(N | Z) { " = NZ(" } else { " = " });
                second(&mut i);
                i.push(if loud(N | Z) { ")" } else { "" });
                i.writes = nz;
                i.tells = register;
            }
            Do::MOVE => {
                first(&mut i);
                i.push(" = ");
                second(&mut i);
            }
            Do::OR | Do::AND | Do::EOR => {
                i.push(if loud(N | Z) { "NZ(" } else { "" });
                first(&mut i);
                i.push(match what {
                    Do::OR => " |= ",
                    Do::AND => " &= ",
                    _ => " ^= ",
                });
                second(&mut i);
                i.push(if loud(N | Z) { ")" } else { "" });
                i.writes = nz;
                i.tells = register;
            }
            Do::ADC | Do::SBC | Do::CMP => {
                i.push(match what {
                    Do::ADC => "ADC(",
                    Do::SBC => "SBC(",
                    _ => "CMP(",
                });
                first(&mut i);
                i.push(", ");
                second(&mut i);
                i.push(")");
                if what == Do::CMP {
                    i.writes = nz | u16::from(C);
                } else {
                    (i.reads, i.writes) = (u16::from(C), all);
                    i.tells = register;
                }
            }
            Do::ASL | Do::LSR | Do::ROL | Do::ROR => {
                let plain = match what {
                    Do::ASL => " <<= 1",
                    Do::LSR => " >>= 1",
                    _ => "",
                };
                if plain.is_empty() || loud(N | Z | C) {
                    call(
                        &mut i,
                        match what {
                            Do::ASL => "ASL",
                            Do::LSR => "LSR",
                            Do::ROL => "ROL",
                            _ => "ROR",
                        },
                    );
                } else {
                    first(&mut i);
                    i.push(plain);
                }
                i.reads = if plain.is_empty() { u16::from(C) } else { 0 };
                i.writes = nz | u16::from(C);
                i.tells = register;
            }
            Do::INC | Do::DEC => {
                let sign = if what == Do::INC { "++" } else { "--" };
                if loud(N | Z) {
                    i.push("NZ(").push(sign);
                    first(&mut i);
                    i.push(")");
                } else {
                    first(&mut i);
                    i.push(sign);
                }
                i.writes = nz;
                i.tells = register;
            }
            Do::INCW | Do::DECW | Do::ADDW | Do::SUBW | Do::CMPW | Do::LDW | Do::STW => {
                let (before, after) = match (what, loud(N | Z)) {
                    (Do::INCW, true) => ("NZ16(++D16(", "))"),
                    (Do::DECW, true) => ("NZ16(--D16(", "))"),
                    (Do::INCW, _) => ("D16(", ")++"),
                    (Do::DECW, _) => ("D16(", ")--"),
                    (Do::ADDW, _) => ("ADD_YA(D16(", "))"),
                    (Do::SUBW, _) => ("SUB_YA(D16(", "))"),
                    (Do::CMPW, _) => ("CMP_YA(D16(", "))"),
                    (Do::LDW, true) => ("YA = NZ16(D16(", "))"),
                    (Do::LDW, _) => ("YA = D16(", ")"),
                    _ => ("D16(", ") = YA"),
                };
                i.push(before).hex(u32::from(bytes[1]), 2, put::u8, 1);
                i.push(after);
                i.writes = match what {
                    Do::ADDW | Do::SUBW => all,
                    Do::CMPW => nz | u16::from(C),
                    Do::STW => 0,
                    _ => nz,
                };
            }
            Do::MUL | Do::DIV | Do::DAA | Do::DAS | Do::XCN => {
                i.push(match what {
                    Do::MUL => "MUL()",
                    Do::DIV => "DIV()",
                    Do::DAA => "DAA()",
                    Do::DAS => "DAS()",
                    _ => "XCN()",
                });
                i.reads = if matches!(what, Do::DAA | Do::DAS) { u16::from(C | H) } else { 0 };
                i.writes = nz
                    | u16::from(match what {
                        Do::DIV => V | H,
                        Do::DAA | Do::DAS => C,
                        _ => 0,
                    });
                i.tells = Some("A").filter(|_| !matches!(what, Do::MUL));
            }
            Do::PUSH => {
                call(&mut i, "PUSH");
                i.reads = if to == At::PSW { all } else { 0 };
            }
            Do::POP if to == At::PSW => {
                i.push("SET_FLAGS(POP())");
                i.writes = all;
            }
            Do::POP => {
                first(&mut i);
                i.push(" = POP()");
            }
            Do::SET1 | Do::CLR1 => {
                i.push(if what == Do::SET1 { "SET_BIT(" } else { "CLEAR_BIT(" });
                first(&mut i);
                i.push(", ").push(&bit).push(")");
            }
            Do::TSET | Do::TCLR => {
                call(&mut i, if what == Do::TSET { "TSB" } else { "TRB" });
                i.writes = nz;
            }
            Do::OR1 | Do::ORN | Do::AND1 | Do::ANDN | Do::EOR1 | Do::MOVB | Do::STB | Do::NOT1 => {
                i.push(match what {
                    Do::OR1 => "C |= BIT(U8(",
                    Do::ORN => "C |= !BIT(U8(",
                    Do::AND1 => "C &= BIT(U8(",
                    Do::ANDN => "C &= !BIT(U8(",
                    Do::EOR1 => "C ^= BIT(U8(",
                    Do::MOVB => "C = BIT(U8(",
                    Do::STB => "PUT_BIT(U8(",
                    _ => "FLIP_BIT(U8(",
                });
                let word = u32::from(u16::from_le_bytes([bytes[1], bytes[2]]));
                i.hex(word & 0x1fff, 4, bit_place, 1);
                i.push("), ").push(&(word >> 13).to_string());
                i.push(if what == Do::STB { ", C)" } else { ")" });
                match what {
                    Do::STB => i.reads = u16::from(C),
                    Do::NOT1 => {}
                    Do::MOVB => i.writes = u16::from(C),
                    // It keeps part of what was there.
                    _ => (i.reads, i.writes) = (u16::from(C), u16::from(C)),
                }
            }
            Do::CLRC | Do::SETC => {
                i.push(if what == Do::CLRC { "C = 0" } else { "C = 1" });
                i.writes = u16::from(C);
            }
            Do::NOTC => {
                i.push("C = !C");
                (i.reads, i.writes) = (u16::from(C), u16::from(C));
            }
            Do::CLRP => _ = i.push("P = 0"),
            Do::SETP => _ = i.push("P = 1"),
            Do::CLRV => {
                i.push("V = HC = 0");
                i.writes = u16::from(V | H);
            }
            Do::EI => _ = i.push("I = 1"),
            Do::DI => _ = i.push("I = 0"),
            Do::SLEEP | Do::STOP | Do::BRK => {
                i.push(match what {
                    Do::SLEEP => "SLEEP()",
                    Do::STOP => "STOP()",
                    _ => "BRK()",
                });
                i.odd = true;
                i.reads = all;
            }
            Do::TCALL => {
                i.push("TCALL(").push(&(opcode >> 4).to_string()).push(")");
                i.reads = all;
                i.odd = true;
            }
            Do::RET => {
                i.push("return");
                i.flow = Flow::Back;
            }
            Do::RETI => {
                i.push("RETURN_IRQ()");
                i.flow = Flow::Back;
                i.writes = 0xff;
                i.odd = true;
            }
            Do::JMP if to == At::a => {
                i.flow = Flow::Goto;
                i.target = Some(u32::from(u16::from_le_bytes([bytes[1], bytes[2]])));
                i.holes.push(Hole { put: put::le16, at: 1 });
            }
            Do::JMP => {
                i.push("JUMP_TO(U16(").hex(u32::from(u16::from_le_bytes([bytes[1], bytes[2]])), 4, put::le16, 1);
                i.push(" + X))");
                i.flow = Flow::Out;
            }
            Do::CALL => {
                i.flow = Flow::Call;
                i.target = Some(u32::from(u16::from_le_bytes([bytes[1], bytes[2]])));
                i.holes.push(Hole { put: put::le16, at: 1 });
            }
            Do::PCALL => {
                i.flow = Flow::Call;
                i.target = Some(0xff00 | u32::from(bytes[1]));
                i.holes.push(Hole { put: top_page, at: 1 });
            }
            Do::BRA => branch(&mut i, "", 0),
            Do::BPL => branch(&mut i, "!N", N),
            Do::BMI => branch(&mut i, "N", N),
            Do::BVC => branch(&mut i, "!V", V),
            Do::BVS => branch(&mut i, "V", V),
            Do::BCC => branch(&mut i, "!C", C),
            Do::BCS => branch(&mut i, "C", C),
            Do::BNE => branch(&mut i, "!Z", Z),
            Do::BEQ => branch(&mut i, "Z", Z),
            Do::BBS | Do::BBC | Do::CBNE | Do::DBNZ => {
                i.push(match what {
                    Do::BBS => "BIT(",
                    Do::BBC => "!BIT(",
                    // Not `A != `, which is a comparison that sets the flags, and a jump.
                    Do::CBNE => "DIFFERS(A, ",
                    _ => "--",
                });
                operand(&mut i, to, bytes, 1);
                match what {
                    Do::BBS | Do::BBC => _ = i.push(", ").push(&bit).push(")"),
                    Do::DBNZ => _ = i.push(" != 0"),
                    _ => _ = i.push(")"),
                }
                let cond = std::mem::take(&mut i.text);
                branch(&mut i, &cond, 0);
            }
        }
        Some(i)
    }

    fn shapes(&self) -> Vec<(Vec<u8>, u8)> {
        let mut out = Vec::new();
        for op in 0..=255u8 {
            if ops()[usize::from(op)].1 == At::b {
                out.extend((0..8).map(|bit| (vec![op, 0, bit << 5], 0)));
            } else {
                out.push((vec![op, 0, 0], 0));
            }
        }
        out
    }

    fn flags(&self) -> u16 {
        u16::from(TOLD)
    }

    fn zero_sign(&self) -> u16 {
        u16::from(N | Z)
    }

    fn tellers(&self) -> &'static [&'static str] {
        &["A", "X", "Y"]
    }

    fn told(&self) -> &'static [(&'static str, &'static str)] {
        &[("Z", "R == 0"), ("!Z", "R != 0"), ("N", "S8(R) < 0"), ("!N", "S8(R) >= 0")]
    }

    fn test(&self, register: &str) -> Option<String> {
        Some(format!("CMP({register}, 0x00)"))
    }

    fn compares(&self) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
        &[("CMP", &[("Z", "=="), ("!Z", "!="), ("C", ">="), ("!C", "<")])]
    }

    fn nop(&self) -> &'static [u8] {
        &[0]
    }
}

/// What the processor is wired to.
pub trait Bus {
    fn fetch(&mut self, at: u16) -> u8 {
        self.read(at)
    }
    fn read(&mut self, at: u16) -> u8;
    fn write(&mut self, at: u16, value: u8);
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Core {
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub sp: u8,
    pub p: u8,
    pub pc: u16,
    pub stopped: bool,
}

impl Core {
    fn fetch(&mut self, bus: &mut dyn Bus) -> u8 {
        let value = bus.fetch(self.pc);
        self.pc = self.pc.wrapping_add(1);
        value
    }

    fn fetch16(&mut self, bus: &mut dyn Bus) -> u16 {
        let low = self.fetch(bus);
        u16::from_le_bytes([low, self.fetch(bus)])
    }

    fn page(&self) -> u16 {
        if self.p & P != 0 { 0x100 } else { 0 }
    }

    fn direct(&self, at: u8) -> u16 {
        self.page() | u16::from(at)
    }

    fn direct16(&self, bus: &mut dyn Bus, at: u8) -> u16 {
        let low = bus.read(self.direct(at));
        u16::from_le_bytes([low, bus.read(self.direct(at.wrapping_add(1)))])
    }

    fn push(&mut self, bus: &mut dyn Bus, value: u8) {
        bus.write(0x100 | u16::from(self.sp), value);
        self.sp = self.sp.wrapping_sub(1);
    }

    fn pop(&mut self, bus: &mut dyn Bus) -> u8 {
        self.sp = self.sp.wrapping_add(1);
        bus.read(0x100 | u16::from(self.sp))
    }

    fn call(&mut self, bus: &mut dyn Bus, to: u16) {
        let [low, high] = self.pc.to_le_bytes();
        self.push(bus, high);
        self.push(bus, low);
        self.pc = to;
    }

    /// Where an operand in memory is.
    fn place(&mut self, bus: &mut dyn Bus, at: At) -> u16 {
        match at {
            At::d => {
                let at = self.fetch(bus);
                self.direct(at)
            }
            At::dx => {
                let at = self.fetch(bus).wrapping_add(self.x);
                self.direct(at)
            }
            At::dy => {
                let at = self.fetch(bus).wrapping_add(self.y);
                self.direct(at)
            }
            At::a => self.fetch16(bus),
            At::ax => self.fetch16(bus).wrapping_add(u16::from(self.x)),
            At::ay => self.fetch16(bus).wrapping_add(u16::from(self.y)),
            At::idx => {
                let at = self.fetch(bus).wrapping_add(self.x);
                self.direct16(bus, at)
            }
            At::idy => {
                let at = self.fetch(bus);
                self.direct16(bus, at).wrapping_add(u16::from(self.y))
            }
            At::iy => self.direct(self.y),
            At::xp => {
                self.x = self.x.wrapping_add(1);
                self.direct(self.x.wrapping_sub(1))
            }
            _ => self.direct(self.x),
        }
    }

    fn register(&mut self, at: At) -> Option<&mut u8> {
        match at {
            At::A => Some(&mut self.a),
            At::X => Some(&mut self.x),
            At::Y => Some(&mut self.y),
            At::SP => Some(&mut self.sp),
            At::PSW => Some(&mut self.p),
            _ => None,
        }
    }

    fn get(&mut self, bus: &mut dyn Bus, at: At) -> u8 {
        if at == At::imm {
            return self.fetch(bus);
        }
        if let Some(register) = self.register(at) {
            return *register;
        }
        let place = self.place(bus, at);
        bus.read(place)
    }

    fn told(&mut self, value: u8) {
        self.p = self.p & !(N | Z) | value & N | u8::from(value == 0) << 1;
    }

    fn told16(&mut self, value: u16) {
        self.p = self.p & !(N | Z) | (value >> 8) as u8 & N | u8::from(value == 0) << 1;
    }

    fn add(&mut self, a: u8, v: u8, carry: u8) -> u8 {
        let all = u16::from(a) + u16::from(v) + u16::from(carry);
        let out = all as u8;
        let over = !(a ^ v) & (a ^ out) & 0x80;
        self.p = self.p & !(V | H | C) | over >> 1 | (a ^ v ^ out) >> 1 & H | (all >> 8) as u8;
        self.told(out);
        out
    }

    fn ya(&self) -> u16 {
        u16::from_le_bytes([self.a, self.y])
    }

    fn set_ya(&mut self, value: u16) {
        [self.a, self.y] = value.to_le_bytes();
    }

    fn branch(&mut self, bus: &mut dyn Bus, taken: bool) -> u32 {
        let away = self.fetch(bus);
        if taken {
            self.pc = self.pc.wrapping_add(away as i8 as u16);
        }
        2 * u32::from(taken)
    }

    /// Runs an instruction; gives the cycles it took.
    pub fn step(&mut self, bus: &mut dyn Bus) -> u32 {
        if self.stopped {
            return 2;
        }
        let opcode = self.fetch(bus);
        let (what, to, from) = ops()[usize::from(opcode)];
        let mut cycles = u32::from(CYCLES[usize::from(opcode)]);
        let carry = self.p & C;
        match what {
            Do::NOP => {}
            Do::MOV | Do::MOVE => {
                let value = self.get(bus, from);
                match self.register(to) {
                    Some(register) => *register = value,
                    None => {
                        let place = self.place(bus, to);
                        bus.write(place, value);
                    }
                }
                if what == Do::MOV {
                    self.told(value);
                }
            }
            Do::OR | Do::AND | Do::EOR | Do::ADC | Do::SBC | Do::CMP => {
                let value = self.get(bus, from);
                let place = if self.register(to).is_some() { None } else { Some(self.place(bus, to)) };
                let was = match place {
                    Some(place) => bus.read(place),
                    None => self.register(to).map_or(0, |r| *r),
                };
                let new = match what {
                    Do::OR => was | value,
                    Do::AND => was & value,
                    Do::EOR => was ^ value,
                    Do::ADC => self.add(was, value, carry),
                    Do::SBC => self.add(was, !value, carry),
                    _ => {
                        self.p = self.p & !C | u8::from(was >= value);
                        self.told(was.wrapping_sub(value));
                        return cycles;
                    }
                };
                self.told(new);
                match place {
                    Some(place) => bus.write(place, new),
                    None => _ = self.register(to).map(|r| *r = new),
                }
            }
            Do::ASL | Do::LSR | Do::ROL | Do::ROR | Do::INC | Do::DEC => {
                let place = if self.register(to).is_some() { None } else { Some(self.place(bus, to)) };
                let v = match place {
                    Some(place) => bus.read(place),
                    None => self.register(to).map_or(0, |r| *r),
                };
                let (new, out) = match what {
                    Do::ASL => (v << 1, v >> 7),
                    Do::ROL => (v << 1 | carry, v >> 7),
                    Do::LSR => (v >> 1, v & 1),
                    Do::ROR => (v >> 1 | carry << 7, v & 1),
                    Do::INC => (v.wrapping_add(1), carry),
                    _ => (v.wrapping_sub(1), carry),
                };
                self.p = self.p & !C | out;
                self.told(new);
                match place {
                    Some(place) => bus.write(place, new),
                    None => _ = self.register(to).map(|r| *r = new),
                }
            }
            Do::INCW | Do::DECW => {
                let at = self.fetch(bus);
                let value = self.direct16(bus, at).wrapping_add(if what == Do::INCW { 1 } else { 0xffff });
                bus.write(self.direct(at), value as u8);
                bus.write(self.direct(at.wrapping_add(1)), (value >> 8) as u8);
                self.told16(value);
            }
            Do::ADDW | Do::SUBW => {
                let at = self.fetch(bus);
                let value = self.direct16(bus, at);
                let value = if what == Do::ADDW { value } else { !value };
                let [low, high] = value.to_le_bytes();
                self.a = self.add(self.a, low, u8::from(what == Do::SUBW));
                let carry = self.p & C;
                self.y = self.add(self.y, high, carry);
                self.told16(self.ya());
            }
            Do::CMPW => {
                let at = self.fetch(bus);
                let value = self.direct16(bus, at);
                self.p = self.p & !C | u8::from(self.ya() >= value);
                self.told16(self.ya().wrapping_sub(value));
            }
            Do::LDW => {
                let at = self.fetch(bus);
                let value = self.direct16(bus, at);
                self.set_ya(value);
                self.told16(value);
            }
            Do::STW => {
                let at = self.fetch(bus);
                bus.write(self.direct(at), self.a);
                bus.write(self.direct(at.wrapping_add(1)), self.y);
            }
            Do::MUL => {
                self.set_ya(u16::from(self.y) * u16::from(self.a));
                self.told(self.y);
            }
            Do::DIV => {
                let (ya, x) = (u32::from(self.ya()), u32::from(self.x));
                self.p &= !(V | H);
                self.p |= if self.y >= self.x { V } else { 0 } | if self.y & 15 >= self.x & 15 { H } else { 0 };
                // Past nine bits of a result it goes wrong in its own way.
                let (a, y) = if u32::from(self.y) < x << 1 {
                    (ya / x, ya % x)
                } else {
                    (255 - (ya - (x << 9)) / (256 - x), x + (ya - (x << 9)) % (256 - x))
                };
                (self.a, self.y) = (a as u8, y as u8);
                self.told(self.a);
            }
            Do::DAA | Do::DAS => {
                let plus = what == Do::DAA;
                if (carry != 0) == plus || self.a > 0x99 {
                    self.a = if plus { self.a.wrapping_add(0x60) } else { self.a.wrapping_sub(0x60) };
                    self.p = if plus { self.p | C } else { self.p & !C };
                }
                if (self.p & H != 0) == plus || self.a & 15 > 9 {
                    self.a = if plus { self.a.wrapping_add(6) } else { self.a.wrapping_sub(6) };
                }
                self.told(self.a);
            }
            Do::XCN => {
                self.a = self.a.rotate_left(4);
                self.told(self.a);
            }
            Do::PUSH => {
                let value = self.register(to).map_or(0, |r| *r);
                self.push(bus, value);
            }
            Do::POP => {
                let value = self.pop(bus);
                _ = self.register(to).map(|r| *r = value);
            }
            Do::SET1 | Do::CLR1 => {
                let place = self.place(bus, to);
                let bit = 1 << (opcode >> 5);
                let value = bus.read(place);
                bus.write(place, if what == Do::SET1 { value | bit } else { value & !bit });
            }
            Do::TSET | Do::TCLR => {
                let place = self.fetch16(bus);
                let value = bus.read(place);
                self.told(self.a.wrapping_sub(value));
                bus.write(place, if what == Do::TSET { value | self.a } else { value & !self.a });
            }
            Do::OR1 | Do::ORN | Do::AND1 | Do::ANDN | Do::EOR1 | Do::MOVB | Do::STB | Do::NOT1 => {
                let word = self.fetch16(bus);
                let (place, n) = (word & 0x1fff, word >> 13);
                let value = bus.read(place);
                let bit = value >> n & 1;
                let new = match what {
                    Do::OR1 => carry | bit,
                    Do::ORN => carry | bit ^ 1,
                    Do::AND1 => carry & bit,
                    Do::ANDN => carry & (bit ^ 1),
                    Do::EOR1 => carry ^ bit,
                    Do::MOVB => bit,
                    _ => {
                        let new = if what == Do::STB { value & !(1 << n) | carry << n } else { value ^ 1 << n };
                        bus.write(place, new);
                        carry
                    }
                };
                self.p = self.p & !C | new;
            }
            Do::CLRC => self.p &= !C,
            Do::SETC => self.p |= C,
            Do::NOTC => self.p ^= C,
            Do::CLRP => self.p &= !P,
            Do::SETP => self.p |= P,
            Do::CLRV => self.p &= !(V | H),
            Do::EI => self.p |= I,
            Do::DI => self.p &= !I,
            Do::SLEEP | Do::STOP => self.stopped = true,
            Do::BRK | Do::TCALL => {
                let at = if what == Do::BRK { 0xffde } else { 0xffde - 2 * u16::from(opcode >> 4) };
                let to = u16::from_le_bytes([bus.read(at), bus.read(at + 1)]);
                self.call(bus, to);
                if what == Do::BRK {
                    self.push(bus, self.p);
                    self.p = self.p & !I | B;
                }
            }
            Do::RET | Do::RETI => {
                if what == Do::RETI {
                    self.p = self.pop(bus);
                }
                let low = self.pop(bus);
                self.pc = u16::from_le_bytes([low, self.pop(bus)]);
            }
            Do::JMP => {
                let at = self.fetch16(bus);
                self.pc = if to == At::a {
                    at
                } else {
                    let at = at.wrapping_add(u16::from(self.x));
                    u16::from_le_bytes([bus.read(at), bus.read(at.wrapping_add(1))])
                };
            }
            Do::CALL => {
                let to = self.fetch16(bus);
                self.call(bus, to);
            }
            Do::PCALL => {
                let to = 0xff00 | u16::from(self.fetch(bus));
                self.call(bus, to);
            }
            Do::BRA => cycles += self.branch(bus, true),
            Do::BPL => cycles += self.branch(bus, self.p & N == 0),
            Do::BMI => cycles += self.branch(bus, self.p & N != 0),
            Do::BVC => cycles += self.branch(bus, self.p & V == 0),
            Do::BVS => cycles += self.branch(bus, self.p & V != 0),
            Do::BCC => cycles += self.branch(bus, carry == 0),
            Do::BCS => cycles += self.branch(bus, carry != 0),
            Do::BNE => cycles += self.branch(bus, self.p & Z == 0),
            Do::BEQ => cycles += self.branch(bus, self.p & Z != 0),
            Do::BBS | Do::BBC | Do::CBNE => {
                let value = self.get(bus, to);
                let taken = match what {
                    Do::CBNE => self.a != value,
                    _ => (value >> (opcode >> 5) & 1 != 0) == (what == Do::BBS),
                };
                cycles += self.branch(bus, taken);
            }
            Do::DBNZ => {
                let new = if to == At::Y {
                    self.y = self.y.wrapping_sub(1);
                    self.y
                } else {
                    let place = self.place(bus, to);
                    let new = bus.read(place).wrapping_sub(1);
                    bus.write(place, new);
                    new
                };
                cycles += self.branch(bus, new != 0);
            }
        }
        cycles
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_instruction_reads_back() {
        let table = table();
        for (mut bytes, _) in Spc700.shapes() {
            bytes[1] = 0x34;
            bytes[2] |= 0x12;
            for live in Spc700.lives() {
                let Some(insn) = table.isa.read(&bytes, 0x4000, 0, *live) else { continue };
                let made = table.make("", insn.flow, insn.cond.as_deref(), &insn.text, insn.target, 0x4000);
                assert!(made.iter().any(|m| m.bytes == bytes[..insn.len]), "{bytes:02x?} {insn:?} {made:?}");
            }
        }
    }
}
