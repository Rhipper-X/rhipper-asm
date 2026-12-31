//! The 6502 and its relatives: the NMOS part of the first consoles (the NES's has no decimal mode),
//! the 65C02 of the Lynx and the `HuC6280` of the PC Engine.
//!
//! [`Core`] runs instructions a bus access at a time, as the part does: what a console's devices do
//! between two accesses of an instruction is up to its [`Bus`].

use std::sync::LazyLock;

use crate::code::isa::{Flow, Insn, Isa, Table, put};

/// Which of the family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Nmos,
    Cmos,
    Huc,
}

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

names!(Do: ADC AND ASL BCC BCS BEQ BIT BMI BNE BPL BRK BVC BVS CLC CLD CLI CLV CMP CPX CPY DEC DEX DEY EOR INC INX INY JMP JSR
    LDA LDX LDY LSR NOP ORA PHA PHP PLA PLP ROL ROR RTI RTS SBC SEC SED SEI STA STX STY TAX TAY TSX TXA TXS TYA
    JAM SLO RLA SRE RRA SAX LAX DCP ISC ANC ALR ARR XAA LXA AXS AHX SHX SHY TAS LAS
    BRA PHX PHY PLX PLY STZ TRB TSB RMB SMB BBR BBS
    SXY ST0 ST1 ST2 TMA TAM TII TDD TIN TIA TAI CSL CSH CLA CLX CLY SWX SWY BSR TST SET);

names!(Mode: imp acc imm zp zpx zpy abs abx aby izx izy izp ind iax rel zpr blk tzp tzx tab tax);

const NMOS: &str = "
BRK imm|ORA izx|JAM|SLO izx|NOP zp|ORA zp|ASL zp|SLO zp|PHP|ORA imm|ASL acc|ANC imm|NOP abs|ORA abs|ASL abs|SLO abs
BPL rel|ORA izy|JAM|SLO izy|NOP zpx|ORA zpx|ASL zpx|SLO zpx|CLC|ORA aby|NOP|SLO aby|NOP abx|ORA abx|ASL abx|SLO abx
JSR abs|AND izx|JAM|RLA izx|BIT zp|AND zp|ROL zp|RLA zp|PLP|AND imm|ROL acc|ANC imm|BIT abs|AND abs|ROL abs|RLA abs
BMI rel|AND izy|JAM|RLA izy|NOP zpx|AND zpx|ROL zpx|RLA zpx|SEC|AND aby|NOP|RLA aby|NOP abx|AND abx|ROL abx|RLA abx
RTI|EOR izx|JAM|SRE izx|NOP zp|EOR zp|LSR zp|SRE zp|PHA|EOR imm|LSR acc|ALR imm|JMP abs|EOR abs|LSR abs|SRE abs
BVC rel|EOR izy|JAM|SRE izy|NOP zpx|EOR zpx|LSR zpx|SRE zpx|CLI|EOR aby|NOP|SRE aby|NOP abx|EOR abx|LSR abx|SRE abx
RTS|ADC izx|JAM|RRA izx|NOP zp|ADC zp|ROR zp|RRA zp|PLA|ADC imm|ROR acc|ARR imm|JMP ind|ADC abs|ROR abs|RRA abs
BVS rel|ADC izy|JAM|RRA izy|NOP zpx|ADC zpx|ROR zpx|RRA zpx|SEI|ADC aby|NOP|RRA aby|NOP abx|ADC abx|ROR abx|RRA abx
NOP imm|STA izx|NOP imm|SAX izx|STY zp|STA zp|STX zp|SAX zp|DEY|NOP imm|TXA|XAA imm|STY abs|STA abs|STX abs|SAX abs
BCC rel|STA izy|JAM|AHX izy|STY zpx|STA zpx|STX zpy|SAX zpy|TYA|STA aby|TXS|TAS aby|SHY abx|STA abx|SHX aby|AHX aby
LDY imm|LDA izx|LDX imm|LAX izx|LDY zp|LDA zp|LDX zp|LAX zp|TAY|LDA imm|TAX|LXA imm|LDY abs|LDA abs|LDX abs|LAX abs
BCS rel|LDA izy|JAM|LAX izy|LDY zpx|LDA zpx|LDX zpy|LAX zpy|CLV|LDA aby|TSX|LAS aby|LDY abx|LDA abx|LDX aby|LAX aby
CPY imm|CMP izx|NOP imm|DCP izx|CPY zp|CMP zp|DEC zp|DCP zp|INY|CMP imm|DEX|AXS imm|CPY abs|CMP abs|DEC abs|DCP abs
BNE rel|CMP izy|JAM|DCP izy|NOP zpx|CMP zpx|DEC zpx|DCP zpx|CLD|CMP aby|NOP|DCP aby|NOP abx|CMP abx|DEC abx|DCP abx
CPX imm|SBC izx|NOP imm|ISC izx|CPX zp|SBC zp|INC zp|ISC zp|INX|SBC imm|NOP|SBC imm|CPX abs|SBC abs|INC abs|ISC abs
BEQ rel|SBC izy|JAM|ISC izy|NOP zpx|SBC zpx|INC zpx|ISC zpx|SED|SBC aby|NOP|ISC aby|NOP abx|SBC abx|INC abx|ISC abx";

/// What the CMOS parts have in other places than the NMOS one: the opcode, the instruction.
const CMOS: &str = "04 TSB zp|0c TSB abs|12 ORA izp|14 TRB zp|1a INC acc|1c TRB abs|32 AND izp|34 BIT zpx|3a DEC acc|3c BIT abx
52 EOR izp|5a PHY|64 STZ zp|72 ADC izp|74 STZ zpx|7a PLY|7c JMP iax|80 BRA rel|89 BIT imm|92 STA izp|9c STZ abs|9e STZ abx
b2 LDA izp|d2 CMP izp|da PHX|f2 SBC izp|fa PLX";

const HUC: &str = "02 SXY|03 ST0 imm|13 ST1 imm|22 SWX|23 ST2 imm|42 SWY|43 TMA imm|44 BSR rel|53 TAM imm|54 CSL|62 CLA|73 TII blk
82 CLX|83 TST tzp|93 TST tab|a3 TST tzx|b3 TST tax|c2 CLY|c3 TDD blk|d3 TIN blk|d4 CSH|e3 TIA blk|f3 TAI blk|f4 SET";

/// The cycles of the `HuC6280`'s instructions, without what a taken branch, a block's bytes and
/// decimal mode add.
#[rustfmt::skip]
const HUC_CYCLES: [u8; 256] = [
    8, 7, 3, 4, 6, 4, 6, 7, 3, 2, 2, 2, 7, 5, 7, 6, 2, 7, 7, 4, 6, 4, 6, 7, 2, 5, 2, 2, 7, 5, 7, 6,
    7, 7, 3, 4, 4, 4, 6, 7, 4, 2, 2, 2, 5, 5, 7, 6, 2, 7, 7, 2, 4, 4, 6, 7, 2, 5, 2, 2, 5, 5, 7, 6,
    7, 7, 3, 4, 8, 4, 6, 7, 3, 2, 2, 2, 4, 5, 7, 6, 2, 7, 7, 5, 3, 4, 6, 7, 2, 5, 3, 2, 2, 5, 7, 6,
    7, 7, 2, 2, 4, 4, 6, 7, 4, 2, 2, 2, 7, 5, 7, 6, 2, 7, 7, 17, 4, 4, 6, 7, 2, 5, 4, 2, 7, 5, 7, 6,
    4, 7, 2, 7, 4, 4, 4, 7, 2, 2, 2, 2, 5, 5, 5, 6, 2, 7, 7, 8, 4, 4, 4, 7, 2, 5, 2, 2, 5, 5, 5, 6,
    2, 7, 2, 7, 4, 4, 4, 7, 2, 2, 2, 2, 5, 5, 5, 6, 2, 7, 7, 8, 4, 4, 4, 7, 2, 5, 2, 2, 5, 5, 5, 6,
    2, 7, 2, 17, 4, 4, 6, 7, 2, 2, 2, 2, 5, 5, 7, 6, 2, 7, 7, 17, 3, 4, 6, 7, 2, 5, 3, 2, 2, 5, 7, 6,
    2, 7, 2, 17, 4, 4, 6, 7, 2, 2, 2, 2, 5, 5, 7, 6, 2, 7, 7, 17, 2, 4, 6, 7, 2, 5, 4, 2, 2, 5, 7, 6,
];

type Op = (Do, Mode);
type Ops = [Op; 256];

fn parse(text: &str) -> Op {
    let (name, mode) = text.trim().split_once(' ').unwrap_or((text.trim(), "imp"));
    (Do::of(name).unwrap_or(Do::JAM), Mode::of(mode).unwrap_or(Mode::imp))
}

fn ops(kind: Kind) -> &'static Ops {
    static ALL: LazyLock<[Ops; 3]> = LazyLock::new(|| {
        let mut nmos = [(Do::JAM, Mode::imp); 256];
        for (op, text) in nmos.iter_mut().zip(NMOS.trim().lines().flat_map(|l| l.split('|'))) {
            *op = parse(text);
        }
        let mut cmos = nmos;
        for (i, op) in cmos.iter_mut().enumerate() {
            // What the NMOS part does by accident the others have nothing for.
            let low = i & 0xf;
            if matches!(low, 3 | 7 | 0xb | 0xf) || matches!(op.0, Do::JAM | Do::SHX | Do::SHY) || op.0 == Do::NOP && i != 0xea {
                *op = (Do::NOP, if matches!(low, 2 | 9 | 0) { Mode::imm } else { op.1 });
                if matches!(low, 3 | 7 | 0xb | 0xf) {
                    op.1 = Mode::imp;
                }
            }
        }
        let also = |ops: &mut Ops, text: &str| {
            for one in text.lines().flat_map(|l| l.split('|')) {
                let (at, op) = one.trim().split_once(' ').unwrap_or_default();
                ops[usize::from_str_radix(at, 16).unwrap_or(0)] = parse(op);
            }
        };
        also(&mut cmos, CMOS);
        let mut huc = cmos;
        also(&mut huc, HUC);
        for n in 0..8 {
            huc[n * 16 + 7] = (Do::RMB, Mode::zp);
            huc[n * 16 + 0x87] = (Do::SMB, Mode::zp);
            huc[n * 16 + 0xf] = (Do::BBR, Mode::zpr);
            huc[n * 16 + 0x8f] = (Do::BBS, Mode::zpr);
        }
        [nmos, cmos, huc]
    });
    &ALL[kind as usize]
}

impl Mode {
    fn len(self) -> usize {
        match self {
            Mode::imp | Mode::acc => 1,
            Mode::imm | Mode::zp | Mode::zpx | Mode::zpy | Mode::izx | Mode::izy | Mode::izp | Mode::rel => 2,
            Mode::abs | Mode::abx | Mode::aby | Mode::ind | Mode::iax | Mode::zpr | Mode::tzp | Mode::tzx => 3,
            Mode::tab | Mode::tax => 4,
            Mode::blk => 7,
        }
    }
}

const C: u8 = 1;
const Z: u8 = 2;
const I: u8 = 4;
const D: u8 = 8;
const B: u8 = 0x10;
const T: u8 = 0x20;
const V: u8 = 0x40;
const N: u8 = 0x80;

/// The family as C.
pub struct C6502 {
    kind: Kind,
}

pub static NMOS_C: C6502 = C6502 { kind: Kind::Nmos };
pub static CMOS_C: C6502 = C6502 { kind: Kind::Cmos };
pub static HUC_C: C6502 = C6502 { kind: Kind::Huc };

/// The tables of the family.
pub fn table(kind: Kind) -> &'static Table {
    static ALL: LazyLock<[Table; 3]> = LazyLock::new(|| [Table::new(&NMOS_C), Table::new(&CMOS_C), Table::new(&HUC_C)]);
    &ALL[kind as usize]
}

/// How many bytes an instruction has.
pub fn length(kind: Kind, opcode: u8) -> usize {
    ops(kind)[usize::from(opcode)].1.len()
}

impl C6502 {
    /// The operand as C: a number, or a place.
    fn operand(&self, insn: &mut Insn, mode: Mode, bytes: &[u8], first: usize) {
        let byte = u32::from(bytes.get(first).copied().unwrap_or(0));
        let word = || u32::from(u16::from_le_bytes([bytes[first], bytes[first + 1]]));
        // The PC Engine's zero page is not at zero.
        let zero = if self.kind == Kind::Huc { "ZP(" } else { "U8(" };
        let around: (&str, &str) = match mode {
            Mode::imm => return insn.hex(byte, 2, put::u8, first),
            Mode::acc => {
                insn.push("A");
                return;
            }
            Mode::abs | Mode::tab => ("U8(", ")"),
            Mode::abx | Mode::tax => ("U8(", " + X)"),
            Mode::aby => ("U8(", " + Y)"),
            Mode::zp | Mode::tzp | Mode::zpr => (zero, ")"),
            Mode::zpx | Mode::tzx => ("ZP(", " + X)"),
            Mode::zpy => ("ZP(", " + Y)"),
            Mode::izx => ("U8(ZP16(", " + X))"),
            Mode::izy => ("U8(ZP16(", ") + Y)"),
            Mode::izp => ("U8(ZP16(", "))"),
            _ => return,
        };
        insn.push(around.0);
        if matches!(mode, Mode::abs | Mode::abx | Mode::aby | Mode::tab | Mode::tax) {
            insn.hex(word(), 4, put::le16, first);
        } else {
            insn.hex(byte, 2, put::u8, first);
        }
        insn.push(around.1);
    }
}

impl Isa for C6502 {
    fn name(&self) -> &'static str {
        match self.kind {
            Kind::Nmos => "m6502",
            Kind::Cmos => "m65c02",
            Kind::Huc => "huc6280",
        }
    }

    fn header(&self) -> &'static str {
        match self.kind {
            Kind::Nmos => include_str!("code/m6502.h"),
            Kind::Cmos => concat!("#define DECIMAL_FLAGS NZ(A)\n", include_str!("code/m6502.h")),
            Kind::Huc => concat!("#define DECIMAL_FLAGS NZ(A)\n#define ZERO_PAGE 0x2000\n#define HUC6280\n", include_str!("code/m6502.h")),
        }
    }

    fn read(&self, bytes: &[u8], at: u32, _: u8, live: u16) -> Option<Insn> {
        let opcode = *bytes.first()?;
        let (what, mode) = ops(self.kind)[usize::from(opcode)];
        let len = mode.len();
        if bytes.len() < len || what == Do::JAM {
            return None;
        }
        let mut i = Insn { len, ..Insn::default() };
        let nz = u16::from(N | Z);
        let loud = |mask: u8| live & u16::from(mask) != 0;
        let operand = |i: &mut Insn| self.operand(i, mode, bytes, 1);
        // `R = value`, with the flags told where they are read.
        let load = |i: &mut Insn, register: &'static str, value: &dyn Fn(&mut Insn)| {
            i.push(register).push(" = ");
            if loud(N | Z) {
                i.push("NZ(");
                value(i);
                i.push(")");
            } else {
                value(i);
            }
            i.tells = Some(register);
            i.writes = nz;
        };
        let store = |i: &mut Insn, value: &str| {
            operand(i);
            i.push(" = ").push(value);
        };
        // `R op= value`.
        let change = |i: &mut Insn, operator: &str| {
            i.push(if loud(N | Z) { "NZ(A " } else { "A " }).push(operator).push(" ");
            operand(i);
            i.push(if loud(N | Z) { ")" } else { "" });
            i.tells = Some("A");
            i.writes = nz;
        };
        let step = |i: &mut Insn, place: &dyn Fn(&mut Insn), sign: &str| {
            if loud(N | Z) {
                i.push("NZ(").push(sign);
                place(i);
                i.push(")");
            } else {
                place(i);
                i.push(sign);
            }
            i.writes = nz;
        };
        // `place = F(place)`, or the operator that does it but for the flags.
        let shift = |i: &mut Insn, function: &str, plain: Option<&str>| {
            // Of a place that is named twice only one is the instruction's field.
            let holes = i.holes.len();
            operand(i);
            i.holes.truncate(holes);
            let place = std::mem::take(&mut i.text);
            match plain.filter(|_| !loud(N | Z | C)) {
                Some(plain) => {
                    operand(i);
                    i.push(plain);
                }
                None => {
                    i.push(function).push("(");
                    operand(i);
                    i.push(")");
                }
            }
            if place == "A" {
                i.tells = Some("A");
            }
            i.writes = nz | u16::from(C);
        };
        let register = |name: &'static str| {
            move |i: &mut Insn| {
                i.push(name);
            }
        };
        let branch = |i: &mut Insn, cond: &str, flag: u8, first: usize| {
            i.flow = Flow::Goto;
            i.cond = (!cond.is_empty()).then(|| cond.to_owned());
            i.reads = u16::from(flag);
            i.target = Some(at.wrapping_add(first as u32 + 1).wrapping_add(bytes[first] as i8 as u32) & 0xffff);
            i.holes.push(crate::code::Hole { put: put::rel8, at: first });
        };
        match what {
            Do::LDA => load(&mut i, "A", &operand),
            Do::LDX => load(&mut i, "X", &operand),
            Do::LDY => load(&mut i, "Y", &operand),
            Do::TAX => load(&mut i, "X", &register("A")),
            Do::TAY => load(&mut i, "Y", &register("A")),
            Do::TXA => load(&mut i, "A", &register("X")),
            Do::TYA => load(&mut i, "A", &register("Y")),
            Do::TSX => load(&mut i, "X", &register("S")),
            Do::PLA => load(&mut i, "A", &register("PULL()")),
            Do::PLX => load(&mut i, "X", &register("PULL()")),
            Do::PLY => load(&mut i, "Y", &register("PULL()")),
            Do::STA => store(&mut i, "A"),
            Do::STX => store(&mut i, "X"),
            Do::STY => store(&mut i, "Y"),
            Do::STZ => store(&mut i, "0"),
            Do::SAX => store(&mut i, "A & X"),
            Do::AND => change(&mut i, "&="),
            Do::ORA => change(&mut i, "|="),
            Do::EOR => change(&mut i, "^="),
            Do::ADC | Do::SBC => {
                i.push(if what == Do::ADC { "ADC(" } else { "SBC(" });
                operand(&mut i);
                i.push(")");
                i.tells = Some("A");
                i.reads = u16::from(C);
                i.writes = u16::from(N | V | Z | C);
            }
            Do::CMP | Do::CPX | Do::CPY => {
                i.push(match what {
                    Do::CMP => "CMP(A, ",
                    Do::CPX => "CMP(X, ",
                    _ => "CMP(Y, ",
                });
                operand(&mut i);
                i.push(")");
                i.writes = u16::from(N | Z | C);
            }
            Do::BIT => {
                i.push(if mode == Mode::imm && self.kind == Kind::Cmos { "BIT_Z(" } else { "BIT(" });
                operand(&mut i);
                i.push(")");
                i.writes = u16::from(if mode == Mode::imm && self.kind == Kind::Cmos { Z } else { N | V | Z });
            }
            Do::INC => step(&mut i, &operand, "++"),
            Do::DEC => step(&mut i, &operand, "--"),
            Do::INX => step(&mut i, &register("X"), "++"),
            Do::INY => step(&mut i, &register("Y"), "++"),
            Do::DEX => step(&mut i, &register("X"), "--"),
            Do::DEY => step(&mut i, &register("Y"), "--"),
            Do::ASL => shift(&mut i, "ASL", Some(" <<= 1")),
            Do::LSR => shift(&mut i, "LSR", Some(" >>= 1")),
            Do::ROL | Do::ROR => {
                shift(&mut i, if what == Do::ROL { "ROL" } else { "ROR" }, None);
                i.reads = u16::from(C);
            }
            Do::TXS => {
                i.push("S = X");
            }
            Do::PHA => {
                i.push("PUSH(A)");
            }
            Do::PHX => {
                i.push("PUSH(X)");
            }
            Do::PHY => {
                i.push("PUSH(Y)");
            }
            Do::PHP => {
                i.push("PUSH(FLAGS())");
                i.reads = u16::from(N | V | D | I | Z | C);
            }
            Do::PLP => {
                i.push("SET_FLAGS(PULL())");
                i.writes = u16::from(N | V | D | I | Z | C);
            }
            Do::CLC | Do::SEC => {
                i.push(if what == Do::CLC { "C = 0" } else { "C = 1" });
                i.writes = u16::from(C);
            }
            Do::CLI => {
                i.push("I = 0");
            }
            Do::SEI => {
                i.push("I = 1");
            }
            Do::CLD => {
                i.push("D = 0");
            }
            Do::SED => {
                i.push("D = 1");
            }
            Do::CLV => {
                i.push("V = 0");
                i.writes = u16::from(V);
            }
            Do::NOP => {
                i.push("NOP(");
                operand(&mut i);
                i.push(")");
                i.odd = opcode != 0xea;
            }
            Do::BRK => {
                i.push("BRK(");
                i.hex(u32::from(bytes[1]), 2, put::u8, 1);
                i.push(")");
                i.odd = true;
                i.reads = u16::from(N | V | D | I | Z | C);
            }
            Do::RTS => {
                i.push("return");
                i.flow = Flow::Back;
            }
            Do::RTI => {
                i.push("RETURN_IRQ()");
                i.flow = Flow::Back;
                i.writes = 0xff;
            }
            Do::JMP if mode == Mode::abs => {
                i.flow = Flow::Goto;
                i.target = Some(u32::from(u16::from_le_bytes([bytes[1], bytes[2]])));
                i.holes.push(crate::code::Hole { put: put::le16, at: 1 });
            }
            Do::JMP => {
                i.push("JUMP_TO(U16(");
                i.hex(u32::from(u16::from_le_bytes([bytes[1], bytes[2]])), 4, put::le16, 1);
                i.push(if mode == Mode::iax { " + X))" } else { "))" });
                i.flow = Flow::Out;
            }
            Do::JSR => {
                i.flow = Flow::Call;
                i.target = Some(u32::from(u16::from_le_bytes([bytes[1], bytes[2]])));
                i.holes.push(crate::code::Hole { put: put::le16, at: 1 });
            }
            Do::BSR => {
                branch(&mut i, "", 0, 1);
                i.flow = Flow::Call;
            }
            Do::BRA => branch(&mut i, "", 0, 1),
            Do::BCC => branch(&mut i, "!C", C, 1),
            Do::BCS => branch(&mut i, "C", C, 1),
            Do::BNE => branch(&mut i, "!Z", Z, 1),
            Do::BEQ => branch(&mut i, "Z", Z, 1),
            Do::BPL => branch(&mut i, "!N", N, 1),
            Do::BMI => branch(&mut i, "N", N, 1),
            Do::BVC => branch(&mut i, "!V", V, 1),
            Do::BVS => branch(&mut i, "V", V, 1),
            Do::BBR | Do::BBS => {
                i.push(if what == Do::BBR { "!BIT_OF(" } else { "BIT_OF(" });
                operand(&mut i);
                i.push(", ").push(&(opcode >> 4 & 7).to_string()).push(")");
                let cond = std::mem::take(&mut i.text);
                branch(&mut i, &cond, 0, 2);
            }
            Do::RMB | Do::SMB => {
                i.push(if what == Do::RMB { "CLEAR_BIT(" } else { "SET_BIT(" });
                operand(&mut i);
                i.push(", ").push(&(opcode >> 4 & 7).to_string()).push(")");
            }
            Do::TRB | Do::TSB => {
                i.push(if what == Do::TRB { "TRB(" } else { "TSB(" });
                operand(&mut i);
                i.push(")");
                i.writes = u16::from(if self.kind == Kind::Huc { N | V | Z } else { Z });
            }
            Do::SXY => {
                i.push("SWAP(X, Y)");
            }
            Do::SWX => {
                i.push("SWAP(A, X)");
            }
            Do::SWY => {
                i.push("SWAP(A, Y)");
            }
            Do::CLA => {
                i.push("A = 0");
            }
            Do::CLX => {
                i.push("X = 0");
            }
            Do::CLY => {
                i.push("Y = 0");
            }
            Do::CSL => {
                i.push("SLOW()");
            }
            Do::CSH => {
                i.push("FAST()");
            }
            Do::SET => {
                i.push("T = 1");
            }
            Do::ST0 | Do::ST1 | Do::ST2 => {
                i.push(match what {
                    Do::ST0 => "VDC_SELECT(",
                    Do::ST1 => "VDC_LOW(",
                    _ => "VDC_HIGH(",
                });
                operand(&mut i);
                i.push(")");
            }
            Do::TAM => {
                i.push("SET_BANK(");
                operand(&mut i);
                i.push(")");
            }
            Do::TMA => {
                i.push("GET_BANK(");
                operand(&mut i);
                i.push(")");
            }
            Do::TST => {
                i.push("TST(");
                i.hex(u32::from(bytes[1]), 2, put::u8, 1);
                i.push(", ");
                self.operand(&mut i, mode, bytes, 2);
                i.push(")");
                i.writes = u16::from(N | V | Z);
            }
            Do::TII | Do::TDD | Do::TIN | Do::TIA | Do::TAI => {
                i.push(match what {
                    Do::TII => "COPY(",
                    Do::TDD => "COPY_DOWN(",
                    Do::TIN => "COPY_TO_PORT(",
                    Do::TIA => "COPY_TO_PAIR(",
                    _ => "COPY_FROM_PAIR(",
                });
                for (n, field) in [1, 3, 5].into_iter().enumerate() {
                    if n > 0 {
                        i.push(", ");
                    }
                    i.hex(u32::from(u16::from_le_bytes([bytes[field], bytes[field + 1]])), 4, put::le16, field);
                }
                i.push(")");
            }
            // What the NMOS part does by accident.
            _ => {
                i.push(match what {
                    Do::SLO => "SLO(",
                    Do::RLA => "RLA(",
                    Do::SRE => "SRE(",
                    Do::RRA => "RRA(",
                    Do::LAX => "LAX(",
                    Do::DCP => "DCP(",
                    Do::ISC => "ISC(",
                    Do::ANC => "ANC(",
                    Do::ALR => "ALR(",
                    Do::ARR => "ARR(",
                    Do::XAA => "XAA(",
                    Do::LXA => "LXA(",
                    Do::AXS => "AXS(",
                    Do::AHX => "AHX(",
                    Do::SHX => "SHX(",
                    Do::SHY => "SHY(",
                    Do::TAS => "TAS(",
                    _ => "LAS(",
                });
                operand(&mut i);
                i.push(")");
                i.odd = true;
                i.reads = u16::from(C);
            }
        }
        match what {
            Do::INX | Do::DEX => i.tells = Some("X"),
            Do::INY | Do::DEY => i.tells = Some("Y"),
            Do::INC | Do::DEC if mode == Mode::acc => i.tells = Some("A"),
            _ => {}
        }
        i.odd |= self.kind != Kind::Huc && opcode == 0xeb;
        Some(i)
    }

    fn shapes(&self) -> Vec<(Vec<u8>, u8)> {
        // What the parts are meant to do before what they do by accident.
        let mut all: Vec<u8> = (0..=255).collect();
        all.sort_by_key(|op| {
            let (what, _) = ops(self.kind)[usize::from(*op)];
            (what == Do::NOP && *op != 0xea, *op == 0xeb, what == Do::JMP, *op)
        });
        all.into_iter().map(|op| (vec![op, 0, 0, 0, 0, 0, 0], 0)).collect()
    }

    fn flags(&self) -> u16 {
        u16::from(N | V | Z | C)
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
        &[0xea]
    }
}

/// What the processor is wired to.
pub trait Bus {
    fn read(&mut self, at: u16) -> u8;
    fn write(&mut self, at: u16, value: u8);
    /// Cycles with no access, which only the `HuC6280` has.
    fn idle(&mut self, _cycles: u32) {}
    /// Which 8 KB of its memory the `HuC6280` has in a part of its addresses.
    fn bank(&mut self, _part: usize, _set: Option<u8>) -> u8 {
        0
    }
    /// The clock of the `HuC6280`.
    fn fast(&mut self, _fast: bool) {}
}

/// The registers of a part of the family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Core {
    pub kind: Kind,
    /// Whether adding in decimal mode adds decimal numbers: the NES's part has that cut out.
    pub decimal: bool,
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub s: u8,
    pub p: u8,
    pub pc: u16,
    /// The interrupt line's level.
    pub irq: bool,
    /// Where the interrupt goes: the `HuC6280` has several.
    pub irq_vector: u16,
    /// A falling edge of the other interrupt line that is still to be taken.
    pub nmi: bool,
    /// It met an instruction that stops it for good.
    pub stuck: bool,
    /// Whether interrupts were held off as the last instruction began to end.
    held: bool,
}

impl Core {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            decimal: true,
            a: 0,
            x: 0,
            y: 0,
            s: 0xfd,
            p: I | T,
            pc: 0,
            irq: false,
            irq_vector: 0xfffe,
            nmi: false,
            stuck: false,
            held: true,
        }
    }

    pub fn reset(&mut self, bus: &mut dyn Bus) {
        self.p = I | if self.kind == Kind::Huc { 0 } else { T };
        self.s = 0xfd;
        self.stuck = false;
        self.pc = self.word(bus, if self.kind == Kind::Huc { 0xfffe } else { 0xfffc });
    }

    fn word(&mut self, bus: &mut dyn Bus, at: u16) -> u16 {
        let low = bus.read(at);
        u16::from_le_bytes([low, bus.read(at.wrapping_add(1))])
    }

    fn fetch(&mut self, bus: &mut dyn Bus) -> u8 {
        let value = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        value
    }

    fn zero(&self) -> u16 {
        if self.kind == Kind::Huc { 0x2000 } else { 0 }
    }

    fn stack(&self) -> u16 {
        self.zero() + 0x100 + u16::from(self.s)
    }

    fn push(&mut self, bus: &mut dyn Bus, value: u8) {
        bus.write(self.stack(), value);
        self.s = self.s.wrapping_sub(1);
    }

    fn pull(&mut self, bus: &mut dyn Bus) -> u8 {
        self.s = self.s.wrapping_add(1);
        bus.read(self.stack())
    }

    fn nz(&mut self, value: u8) -> u8 {
        self.flag(Z, value == 0);
        self.flag(N, value & 0x80 != 0);
        value
    }

    fn flag(&mut self, flag: u8, on: bool) {
        if on {
            self.p |= flag;
        } else {
            self.p &= !flag;
        }
    }

    fn interrupt(&mut self, bus: &mut dyn Bus, vector: u16, brk: bool) {
        if !brk {
            bus.read(self.pc);
            bus.read(self.pc);
        }
        let [low, high] = self.pc.to_le_bytes();
        self.push(bus, high);
        self.push(bus, low);
        let always = if self.kind == Kind::Huc { 0 } else { T };
        self.push(bus, self.p & !B | always | if brk { B } else { 0 });
        self.p |= I;
        self.p &= if self.kind == Kind::Nmos { !0 } else { !D };
        if self.kind == Kind::Huc {
            self.p &= !T;
            bus.idle(8);
        }
        self.pc = self.word(bus, vector);
        self.held = true;
    }

    /// The address of a memory operand. The accesses the NMOS part makes on the way, which some
    /// devices take notice of, are made; `store` is for those that make one more.
    fn address(&mut self, bus: &mut dyn Bus, mode: Mode, store: bool) -> u16 {
        let zero = self.zero();
        let indexed = |bus: &mut dyn Bus, kind: Kind, base: u16, index: u8| {
            let at = base.wrapping_add(u16::from(index));
            if kind != Kind::Huc && (store || at & 0xff00 != base & 0xff00) {
                bus.read(base & 0xff00 | at & 0xff);
            }
            at
        };
        match mode {
            Mode::zp | Mode::zpr | Mode::tzp => zero + u16::from(self.fetch(bus)),
            Mode::zpx | Mode::zpy | Mode::tzx => {
                let base = self.fetch(bus);
                if self.kind != Kind::Huc {
                    bus.read(u16::from(base));
                }
                zero + u16::from(base.wrapping_add(if mode == Mode::zpy { self.y } else { self.x }))
            }
            Mode::abs | Mode::tab => {
                let low = self.fetch(bus);
                u16::from_le_bytes([low, self.fetch(bus)])
            }
            Mode::abx | Mode::aby | Mode::tax => {
                let low = self.fetch(bus);
                let base = u16::from_le_bytes([low, self.fetch(bus)]);
                indexed(bus, self.kind, base, if mode == Mode::aby { self.y } else { self.x })
            }
            Mode::izx | Mode::izy | Mode::izp => {
                let mut pointer = self.fetch(bus);
                if mode == Mode::izx {
                    if self.kind != Kind::Huc {
                        bus.read(u16::from(pointer));
                    }
                    pointer = pointer.wrapping_add(self.x);
                }
                let low = bus.read(zero + u16::from(pointer));
                let base = u16::from_le_bytes([low, bus.read(zero + u16::from(pointer.wrapping_add(1)))]);
                if mode == Mode::izy { indexed(bus, self.kind, base, self.y) } else { base }
            }
            _ => 0,
        }
    }

    fn value(&mut self, bus: &mut dyn Bus, mode: Mode) -> u8 {
        if mode == Mode::imm {
            return self.fetch(bus);
        }
        let at = self.address(bus, mode, false);
        bus.read(at)
    }

    /// Reads, changes and writes back.
    fn modify(&mut self, bus: &mut dyn Bus, mode: Mode, change: impl Fn(&mut Self, u8) -> u8) -> u8 {
        if mode == Mode::acc {
            if self.kind != Kind::Huc {
                bus.read(self.pc);
            }
            self.a = change(self, self.a);
            return self.a;
        }
        let at = self.address(bus, mode, true);
        let old = bus.read(at);
        match self.kind {
            Kind::Nmos => bus.write(at, old),
            Kind::Cmos => _ = bus.read(at),
            Kind::Huc => {}
        }
        let new = change(self, old);
        bus.write(at, new);
        new
    }

    fn asl(&mut self, v: u8) -> u8 {
        self.flag(C, v & 0x80 != 0);
        self.nz(v << 1)
    }

    fn lsr(&mut self, v: u8) -> u8 {
        self.flag(C, v & 1 != 0);
        self.nz(v >> 1)
    }

    fn rol(&mut self, v: u8) -> u8 {
        let carry = self.p & C;
        self.flag(C, v & 0x80 != 0);
        self.nz(v << 1 | carry)
    }

    fn ror(&mut self, v: u8) -> u8 {
        let carry = self.p & C;
        self.flag(C, v & 1 != 0);
        self.nz(v >> 1 | carry << 7)
    }

    fn compare(&mut self, register: u8, v: u8) {
        self.flag(C, register >= v);
        self.nz(register.wrapping_sub(v));
    }

    fn add(&mut self, a: u8, v: u8) -> u8 {
        let carry = u16::from(self.p & C);
        let sum = u16::from(a) + u16::from(v) + carry;
        if self.p & D == 0 || !self.decimal {
            self.flag(C, sum > 0xff);
            self.flag(V, !(a ^ v) & (a ^ sum as u8) & 0x80 != 0);
            return self.nz(sum as u8);
        }
        let mut low = u16::from(a & 0xf) + u16::from(v & 0xf) + carry;
        if low > 9 {
            low += 6;
        }
        let mut all = u16::from(a & 0xf0) + u16::from(v & 0xf0) + if low > 0xf { 0x10 } else { 0 } + (low & 0xf);
        self.nz(sum as u8);
        if self.kind == Kind::Nmos {
            self.flag(N, all & 0x80 != 0);
        }
        self.flag(V, !(a ^ v) & (a ^ all as u8) & 0x80 != 0);
        if all > 0x9f {
            all += 0x60;
        }
        self.flag(C, all > 0xff);
        if self.kind != Kind::Nmos {
            self.nz(all as u8);
        }
        all as u8
    }

    fn subtract(&mut self, v: u8) {
        let (a, borrow) = (self.a, 1 - i16::from(self.p & C));
        let decimal = self.p & D != 0 && self.decimal;
        let p = self.p;
        self.p &= !D;
        let binary = self.add(a, !v);
        self.p |= p & D;
        self.a = binary;
        if decimal {
            let mut low = i16::from(a & 0xf) - i16::from(v & 0xf) - borrow;
            let mut high = i16::from(a >> 4) - i16::from(v >> 4);
            if low < 0 {
                low -= 6;
                high -= 1;
            }
            if high < 0 {
                high -= 6;
            }
            self.a = (high << 4) as u8 | (low & 0xf) as u8;
            if self.kind != Kind::Nmos {
                self.nz(self.a);
            }
        }
    }

    fn branch(&mut self, bus: &mut dyn Bus, taken: bool) {
        let away = self.fetch(bus);
        if !taken {
            return;
        }
        let to = self.pc.wrapping_add(away as i8 as u16);
        if self.kind == Kind::Huc {
            bus.idle(2);
        } else {
            bus.read(self.pc);
            if to & 0xff00 != self.pc & 0xff00 {
                bus.read(self.pc & 0xff00 | to & 0xff);
            }
        }
        self.pc = to;
    }

    /// Takes an interrupt that is due, or runs an instruction.
    pub fn step(&mut self, bus: &mut dyn Bus) {
        if self.stuck {
            bus.read(self.pc);
            return;
        }
        if self.nmi {
            self.nmi = false;
            return self.interrupt(bus, if self.kind == Kind::Huc { 0xfffc } else { 0xfffa }, false);
        }
        if self.irq && !self.held {
            return self.interrupt(bus, self.irq_vector, false);
        }
        let opcode = self.fetch(bus);
        let (what, mode) = ops(self.kind)[usize::from(opcode)];
        let before = self.p & I != 0;
        let huc = self.kind == Kind::Huc;
        if huc {
            bus.idle(u32::from(HUC_CYCLES[usize::from(opcode)]));
        } else if mode == Mode::imp {
            // The byte after an instruction of one byte is read, and read again.
            if what != Do::JAM {
                bus.read(self.pc);
            }
        }
        // With T set, the accumulator of these is a byte of the zero page.
        let on_page = huc && self.p & T != 0;
        self.p &= if huc { !T } else { !0 };
        match what {
            Do::LDA => {
                let v = self.value(bus, mode);
                self.a = self.nz(v);
            }
            Do::LDX => {
                let v = self.value(bus, mode);
                self.x = self.nz(v);
            }
            Do::LDY => {
                let v = self.value(bus, mode);
                self.y = self.nz(v);
            }
            Do::STA | Do::STX | Do::STY | Do::STZ | Do::SAX => {
                let at = self.address(bus, mode, true);
                let v = match what {
                    Do::STA => self.a,
                    Do::STX => self.x,
                    Do::STY => self.y,
                    Do::SAX => self.a & self.x,
                    _ => 0,
                };
                bus.write(at, v);
            }
            Do::TAX => self.x = self.nz(self.a),
            Do::TAY => self.y = self.nz(self.a),
            Do::TXA => self.a = self.nz(self.x),
            Do::TYA => self.a = self.nz(self.y),
            Do::TSX => self.x = self.nz(self.s),
            Do::TXS => self.s = self.x,
            Do::AND | Do::ORA | Do::EOR | Do::ADC => {
                let v = self.value(bus, mode);
                let at = 0x2000 + u16::from(self.x);
                let a = if on_page { bus.read(at) } else { self.a };
                let r = match what {
                    Do::AND => self.nz(a & v),
                    Do::ORA => self.nz(a | v),
                    Do::EOR => self.nz(a ^ v),
                    _ => self.add(a, v),
                };
                if on_page {
                    bus.write(at, r);
                    bus.idle(3);
                } else {
                    self.a = r;
                }
            }
            Do::SBC => {
                let v = self.value(bus, mode);
                self.subtract(v);
            }
            Do::CMP | Do::CPX | Do::CPY => {
                let v = self.value(bus, mode);
                self.compare(
                    match what {
                        Do::CMP => self.a,
                        Do::CPX => self.x,
                        _ => self.y,
                    },
                    v,
                );
            }
            Do::BIT => {
                let v = self.value(bus, mode);
                self.flag(Z, self.a & v == 0);
                if mode != Mode::imm || huc {
                    self.flag(N, v & N != 0);
                    self.flag(V, v & V != 0);
                }
            }
            Do::TST => {
                let mask = self.fetch(bus);
                let v = self.value(bus, mode);
                self.flag(Z, mask & v == 0);
                self.flag(N, v & N != 0);
                self.flag(V, v & V != 0);
            }
            Do::TRB | Do::TSB => {
                let at = self.address(bus, mode, false);
                let v = bus.read(at);
                if !huc {
                    bus.read(at);
                }
                self.flag(Z, self.a & v == 0);
                if huc {
                    self.flag(N, v & N != 0);
                    self.flag(V, v & V != 0);
                }
                bus.write(at, if what == Do::TSB { v | self.a } else { v & !self.a });
            }
            Do::RMB | Do::SMB => {
                let at = self.address(bus, mode, false);
                let v = bus.read(at);
                let bit = 1 << (opcode >> 4 & 7);
                bus.write(at, if what == Do::SMB { v | bit } else { v & !bit });
            }
            Do::BBR | Do::BBS => {
                let v = self.value(bus, mode);
                self.branch(bus, (v >> (opcode >> 4 & 7) & 1 != 0) == (what == Do::BBS));
            }
            Do::INC => _ = self.modify(bus, mode, |c, v| c.nz(v.wrapping_add(1))),
            Do::DEC => _ = self.modify(bus, mode, |c, v| c.nz(v.wrapping_sub(1))),
            Do::ASL => _ = self.modify(bus, mode, Self::asl),
            Do::LSR => _ = self.modify(bus, mode, Self::lsr),
            Do::ROL => _ = self.modify(bus, mode, Self::rol),
            Do::ROR => _ = self.modify(bus, mode, Self::ror),
            Do::INX => self.x = self.nz(self.x.wrapping_add(1)),
            Do::INY => self.y = self.nz(self.y.wrapping_add(1)),
            Do::DEX => self.x = self.nz(self.x.wrapping_sub(1)),
            Do::DEY => self.y = self.nz(self.y.wrapping_sub(1)),
            Do::PHA => self.push(bus, self.a),
            Do::PHX => self.push(bus, self.x),
            Do::PHY => self.push(bus, self.y),
            Do::PHP => self.push(bus, self.p | B | if huc { 0 } else { T }),
            Do::PLA | Do::PLX | Do::PLY => {
                if !huc {
                    bus.read(self.stack());
                }
                let v = self.pull(bus);
                self.nz(v);
                match what {
                    Do::PLA => self.a = v,
                    Do::PLX => self.x = v,
                    _ => self.y = v,
                }
            }
            Do::PLP => {
                if !huc {
                    bus.read(self.stack());
                }
                self.p = self.pull(bus) & !B | if huc { 0 } else { T };
            }
            Do::CLC => self.p &= !C,
            Do::SEC => self.p |= C,
            Do::CLI => self.p &= !I,
            Do::SEI => self.p |= I,
            Do::CLV => self.p &= !V,
            Do::CLD => self.p &= !D,
            Do::SED => self.p |= D,
            Do::NOP => {
                if !matches!(mode, Mode::imp | Mode::acc) {
                    self.value(bus, mode);
                }
            }
            Do::BRK => {
                self.fetch(bus);
                self.interrupt(bus, if huc { 0xfff6 } else { 0xfffe }, true);
            }
            Do::RTS => {
                if !huc {
                    bus.read(self.stack());
                }
                let low = self.pull(bus);
                self.pc = u16::from_le_bytes([low, self.pull(bus)]);
                self.fetch(bus);
            }
            Do::RTI => {
                if !huc {
                    bus.read(self.stack());
                }
                self.p = self.pull(bus) & !B | if huc { 0 } else { T };
                let low = self.pull(bus);
                self.pc = u16::from_le_bytes([low, self.pull(bus)]);
                // Its flags count at once.
                self.held = self.p & I != 0;
                return;
            }
            Do::JMP => {
                let low = self.fetch(bus);
                let at = u16::from_le_bytes([low, self.fetch(bus)]);
                self.pc = match mode {
                    Mode::abs => at,
                    Mode::ind if self.kind == Kind::Nmos => {
                        // The pointer does not cross a page.
                        let low = bus.read(at);
                        u16::from_le_bytes([low, bus.read(at & 0xff00 | at.wrapping_add(1) & 0xff)])
                    }
                    _ => {
                        if !huc {
                            bus.read(self.pc);
                        }
                        self.word(bus, if mode == Mode::iax { at.wrapping_add(u16::from(self.x)) } else { at })
                    }
                };
            }
            Do::JSR => {
                let low = self.fetch(bus);
                if !huc {
                    bus.read(self.stack());
                }
                let [back, back_high] = self.pc.to_le_bytes();
                self.push(bus, back_high);
                self.push(bus, back);
                self.pc = u16::from_le_bytes([low, bus.read(self.pc)]);
            }
            Do::BSR => {
                let [back, back_high] = self.pc.to_le_bytes();
                self.push(bus, back_high);
                self.push(bus, back);
                let away = self.fetch(bus);
                self.pc = self.pc.wrapping_add(away as i8 as u16);
            }
            Do::BRA => self.branch(bus, true),
            Do::BCC => self.branch(bus, self.p & C == 0),
            Do::BCS => self.branch(bus, self.p & C != 0),
            Do::BNE => self.branch(bus, self.p & Z == 0),
            Do::BEQ => self.branch(bus, self.p & Z != 0),
            Do::BPL => self.branch(bus, self.p & N == 0),
            Do::BMI => self.branch(bus, self.p & N != 0),
            Do::BVC => self.branch(bus, self.p & V == 0),
            Do::BVS => self.branch(bus, self.p & V != 0),
            Do::SXY => std::mem::swap(&mut self.x, &mut self.y),
            Do::SWX => std::mem::swap(&mut self.a, &mut self.x),
            Do::SWY => std::mem::swap(&mut self.a, &mut self.y),
            Do::CLA => self.a = 0,
            Do::CLX => self.x = 0,
            Do::CLY => self.y = 0,
            Do::CSL => bus.fast(false),
            Do::CSH => bus.fast(true),
            Do::SET => self.p |= T,
            Do::ST0 | Do::ST1 | Do::ST2 => {
                let v = self.fetch(bus);
                // Straight to the video chip, wherever its bank is.
                bus.bank(8 + usize::from(what == Do::ST1) + 2 * usize::from(what == Do::ST2), Some(v));
            }
            Do::TAM => {
                let parts = self.fetch(bus);
                for part in (0..8).filter(|p| parts >> p & 1 != 0) {
                    bus.bank(part, Some(self.a));
                }
            }
            Do::TMA => {
                let parts = self.fetch(bus);
                if parts != 0 {
                    self.a = bus.bank(parts.trailing_zeros() as usize, None);
                }
            }
            Do::TII | Do::TDD | Do::TIN | Do::TIA | Do::TAI => {
                let mut next = || {
                    let low = self.fetch(bus);
                    u16::from_le_bytes([low, self.fetch(bus)])
                };
                let (from, to, count) = (next(), next(), next());
                let count = if count == 0 { 0x1_0000 } else { u32::from(count) };
                for n in 0..count {
                    let (n, pair) = (n as u16, n as u16 & 1);
                    let (f, t) = match what {
                        Do::TII => (n, n),
                        Do::TDD => (n.wrapping_neg(), n.wrapping_neg()),
                        Do::TIN => (n, 0),
                        Do::TIA => (n, pair),
                        _ => (pair, n),
                    };
                    let v = bus.read(from.wrapping_add(f));
                    bus.write(to.wrapping_add(t), v);
                    bus.idle(6);
                }
            }
            // What the NMOS part does by accident.
            Do::SLO => {
                let v = self.modify(bus, mode, Self::asl);
                self.a = self.nz(self.a | v);
            }
            Do::RLA => {
                let v = self.modify(bus, mode, Self::rol);
                self.a = self.nz(self.a & v);
            }
            Do::SRE => {
                let v = self.modify(bus, mode, Self::lsr);
                self.a = self.nz(self.a ^ v);
            }
            Do::RRA => {
                let v = self.modify(bus, mode, Self::ror);
                self.a = self.add(self.a, v);
            }
            Do::DCP => {
                let v = self.modify(bus, mode, |_, v| v.wrapping_sub(1));
                self.compare(self.a, v);
            }
            Do::ISC => {
                let v = self.modify(bus, mode, |_, v| v.wrapping_add(1));
                self.subtract(v);
            }
            Do::LAX | Do::LXA => {
                let v = self.value(bus, mode);
                self.a = self.nz(v);
                self.x = v;
            }
            Do::ANC => {
                let v = self.value(bus, mode);
                self.a = self.nz(self.a & v);
                self.flag(C, self.a & 0x80 != 0);
            }
            Do::ALR => {
                let v = self.value(bus, mode);
                self.a = self.lsr(self.a & v);
            }
            Do::ARR => {
                let v = self.value(bus, mode);
                self.a = self.nz((self.a & v) >> 1 | self.p << 7);
                self.flag(C, self.a & 0x40 != 0);
                self.flag(V, (self.a >> 6 ^ self.a >> 5) & 1 != 0);
            }
            Do::AXS => {
                let v = self.value(bus, mode);
                let both = self.a & self.x;
                self.compare(both, v);
                self.x = both.wrapping_sub(v);
            }
            Do::XAA => {
                let v = self.value(bus, mode);
                self.a = self.nz(self.x & v);
            }
            Do::AHX | Do::SHX | Do::SHY | Do::TAS => {
                let at = self.address(bus, mode, true);
                let index = if what == Do::SHY { self.x } else { self.y };
                let high = (at.wrapping_sub(u16::from(index)) >> 8) as u8;
                if what == Do::TAS {
                    self.s = self.a & self.x;
                }
                let v = match what {
                    Do::SHX => self.x,
                    Do::SHY => self.y,
                    _ => self.a & self.x,
                };
                bus.write(at, v & high.wrapping_add(1));
            }
            Do::LAS => {
                let v = self.value(bus, mode) & self.s;
                self.a = self.nz(v);
                self.x = v;
                self.s = v;
            }
            Do::JAM => self.stuck = true,
        }
        // An instruction that changes the interrupt flag does so after the line was looked at.
        let late = matches!(what, Do::CLI | Do::SEI | Do::PLP);
        self.held = if late { before } else { self.p & I != 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Memory(Vec<u8>, u32);

    impl Bus for Memory {
        fn read(&mut self, at: u16) -> u8 {
            self.1 += 1;
            self.0[usize::from(at)]
        }
        fn write(&mut self, at: u16, value: u8) {
            self.1 += 1;
            self.0[usize::from(at)] = value;
        }
    }

    #[test]
    fn every_instruction_reads_back() {
        for kind in [Kind::Nmos, Kind::Cmos, Kind::Huc] {
            let table = table(kind);
            for opcode in 0..=255u8 {
                let bytes = [opcode, 0x34, 0x12, 0x56, 0x34, 0x78, 0x56];
                for live in [0, 0xffff] {
                    let Some(insn) = table.isa.read(&bytes, 0x8000, 0, live) else { continue };
                    let made = table.make("", insn.flow, insn.cond.as_deref(), &insn.text, insn.target, 0x8000);
                    assert!(made.iter().any(|m| m.bytes == bytes[..insn.len]), "{opcode:02x} {insn:?} {made:?}");
                }
            }
        }
    }

    #[test]
    fn instructions_take_their_cycles() {
        // LDA $12F0,X over a page; STA $1200,X; INC $10; BNE taken; JSR; RTS.
        let mut memory = Memory(vec![0; 0x1_0000], 0);
        let program = [0xbd, 0xf0, 0x12, 0x9d, 0x00, 0x12, 0xe6, 0x10, 0xd0, 0x00, 0x20, 0x0e, 0x80, 0xea, 0x60];
        memory.0[0x8000..0x8000 + program.len()].copy_from_slice(&program);
        let mut core = Core { pc: 0x8000, x: 0x20, ..Core::new(Kind::Nmos) };
        let mut took = Vec::new();
        for _ in 0..6 {
            memory.1 = 0;
            core.step(&mut memory);
            took.push(memory.1);
        }
        assert_eq!((took, core.pc), (vec![5, 5, 5, 3, 6, 6], 0x800d));
    }

    #[test]
    fn decimal_numbers_add_and_subtract() {
        let mut core = Core { a: 0x58, p: D | C, ..Core::new(Kind::Nmos) };
        core.a = core.add(0x58, 0x46);
        assert_eq!((core.a, core.p & C), (0x05, C));
        core.subtract(0x06);
        assert_eq!((core.a, core.p & C), (0x99, 0));
    }
}
