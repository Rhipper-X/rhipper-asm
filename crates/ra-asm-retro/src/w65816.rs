//! The 65816 of the Super Nintendo: its statements and its interpreter.
//!
//! How wide `A` and the index registers are is two flags of the processor, and the bytes of an
//! instruction do not say it. So the statements do: `AL`, `XL` and `YL` are the low halves, `B8` and
//! `B16` the bytes and pairs of the data bank. The mode of an instruction is the two flags, 1 for a
//! narrow `A` and 2 for narrow index registers.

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

names!(Do: ADC AND ASL BCC BCS BEQ BIT BMI BNE BPL BRA BRK BRL BVC BVS CLC CLD CLI CLV CMP COP CPX CPY DEC DEX DEY EOR INC INX INY
    JML JMP JSL JSR LDA LDX LDY LSR MVN MVP NOP ORA PEA PEI PER PHA PHB PHD PHK PHP PHX PHY PLA PLB PLD PLP PLX PLY REP ROL ROR RTI
    RTL RTS SBC SEC SED SEI SEP STA STP STX STY STZ TAX TAY TCD TCS TDC TRB TSB TSC TSX TXA TXS TXY TYA TYX WAI WDM XBA XCE);

names!(Mode: imp acc imm wide dp dpx dpy abs abx aby lng lnx izx izy izp ild ily sr isy ind iax ial rel rll blk);

const ALL: &str = "
BRK imm|ORA izx|COP imm|ORA sr|TSB dp|ORA dp|ASL dp|ORA ild|PHP|ORA wide|ASL acc|PHD|TSB abs|ORA abs|ASL abs|ORA lng
BPL rel|ORA izy|ORA izp|ORA isy|TRB dp|ORA dpx|ASL dpx|ORA ily|CLC|ORA aby|INC acc|TCS|TRB abs|ORA abx|ASL abx|ORA lnx
JSR abs|AND izx|JSL lng|AND sr|BIT dp|AND dp|ROL dp|AND ild|PLP|AND wide|ROL acc|PLD|BIT abs|AND abs|ROL abs|AND lng
BMI rel|AND izy|AND izp|AND isy|BIT dpx|AND dpx|ROL dpx|AND ily|SEC|AND aby|DEC acc|TSC|BIT abx|AND abx|ROL abx|AND lnx
RTI|EOR izx|WDM imm|EOR sr|MVP blk|EOR dp|LSR dp|EOR ild|PHA|EOR wide|LSR acc|PHK|JMP abs|EOR abs|LSR abs|EOR lng
BVC rel|EOR izy|EOR izp|EOR isy|MVN blk|EOR dpx|LSR dpx|EOR ily|CLI|EOR aby|PHY|TCD|JML lng|EOR abx|LSR abx|EOR lnx
RTS|ADC izx|PER rll|ADC sr|STZ dp|ADC dp|ROR dp|ADC ild|PLA|ADC wide|ROR acc|RTL|JMP ind|ADC abs|ROR abs|ADC lng
BVS rel|ADC izy|ADC izp|ADC isy|STZ dpx|ADC dpx|ROR dpx|ADC ily|SEI|ADC aby|PLY|TDC|JMP iax|ADC abx|ROR abx|ADC lnx
BRA rel|STA izx|BRL rll|STA sr|STY dp|STA dp|STX dp|STA ild|DEY|BIT wide|TXA|PHB|STY abs|STA abs|STX abs|STA lng
BCC rel|STA izy|STA izp|STA isy|STY dpx|STA dpx|STX dpy|STA ily|TYA|STA aby|TXS|TXY|STZ abs|STA abx|STZ abx|STA lnx
LDY wide|LDA izx|LDX wide|LDA sr|LDY dp|LDA dp|LDX dp|LDA ild|TAY|LDA wide|TAX|PLB|LDY abs|LDA abs|LDX abs|LDA lng
BCS rel|LDA izy|LDA izp|LDA isy|LDY dpx|LDA dpx|LDX dpy|LDA ily|CLV|LDA aby|TSX|TYX|LDY abx|LDA abx|LDX aby|LDA lnx
CPY wide|CMP izx|REP imm|CMP sr|CPY dp|CMP dp|DEC dp|CMP ild|INY|CMP wide|DEX|WAI|CPY abs|CMP abs|DEC abs|CMP lng
BNE rel|CMP izy|CMP izp|CMP isy|PEI dp|CMP dpx|DEC dpx|CMP ily|CLD|CMP aby|PHX|STP|JML ial|CMP abx|DEC abx|CMP lnx
CPX wide|SBC izx|SEP imm|SBC sr|CPX dp|SBC dp|INC dp|SBC ild|INX|SBC wide|NOP|XBA|CPX abs|SBC abs|INC abs|SBC lng
BEQ rel|SBC izy|SBC izp|SBC isy|PEA abs|SBC dpx|INC dpx|SBC ily|SED|SBC aby|PLX|XCE|JSR iax|SBC abx|INC abx|SBC lnx";

type Op = (Do, Mode);

fn ops() -> &'static [Op; 256] {
    static OPS: LazyLock<[Op; 256]> = LazyLock::new(|| {
        let mut ops = [(Do::NOP, Mode::imp); 256];
        for (op, text) in ops.iter_mut().zip(ALL.trim().lines().flat_map(|l| l.split('|'))) {
            let (name, mode) = text.trim().split_once(' ').unwrap_or((text.trim(), "imp"));
            *op = (Do::of(name).unwrap_or(Do::NOP), Mode::of(mode).unwrap_or(Mode::imp));
        }
        ops
    });
    &OPS
}

const C: u8 = 1;
const Z: u8 = 2;
const I: u8 = 4;
const D: u8 = 8;
const X: u8 = 0x10;
const M: u8 = 0x20;
const V: u8 = 0x40;
const N: u8 = 0x80;
const TOLD: u8 = N | V | Z | C;

impl Do {
    /// Whether it is as wide as the index registers, and not as `A`.
    fn of_index(self) -> bool {
        matches!(
            self,
            Self::LDX
                | Self::LDY
                | Self::STX
                | Self::STY
                | Self::CPX
                | Self::CPY
                | Self::INX
                | Self::INY
                | Self::DEX
                | Self::DEY
                | Self::TAX
                | Self::TAY
                | Self::TSX
                | Self::TXY
                | Self::TYX
                | Self::PHX
                | Self::PHY
                | Self::PLX
                | Self::PLY
        )
    }
}

/// How many bytes an instruction has in a mode.
pub fn length(opcode: u8, mode: u8) -> usize {
    let (what, how) = ops()[usize::from(opcode)];
    match how {
        Mode::imp | Mode::acc => 1,
        Mode::wide => 3 - usize::from(mode & if what.of_index() { 2 } else { 1 } != 0),
        Mode::abs | Mode::abx | Mode::aby | Mode::ind | Mode::iax | Mode::ial | Mode::rll | Mode::blk => 3,
        Mode::lng | Mode::lnx => 4,
        _ => 2,
    }
}

/// An address in the bank of the instruction.
fn near(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
    put::le16(value & 0xffff, bytes, at, here) && value >> 16 == here >> 16
}

/// An address as a signed pair of bytes from the end of the instruction.
fn rel16(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
    let away = value.wrapping_sub(here.wrapping_add(at as u32 + 2));
    put::le16(away & 0xffff, bytes, at, here) && value >> 16 == here >> 16
}

/// The same for the low half of an address.
fn beside(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
    put::le16(value.wrapping_sub(here.wrapping_add(at as u32 + 2)) & 0xffff, bytes, at, here) && value < 0x1_0000
}

pub struct W65816;

pub fn table() -> &'static Table {
    static TABLE: LazyLock<Table> = LazyLock::new(|| Table::new(&W65816));
    &TABLE
}

/// The operand as C. `wide` is whether it has two bytes.
fn operand(insn: &mut Insn, mode: Mode, bytes: &[u8], wide: bool) {
    let byte = u32::from(bytes.get(1).copied().unwrap_or(0));
    let word = byte | u32::from(bytes.get(2).copied().unwrap_or(0)) << 8;
    let long = word | u32::from(bytes.get(3).copied().unwrap_or(0)) << 16;
    let size = if wide { "16(" } else { "8(" };
    let (kind, before, after) = match mode {
        Mode::imm => return insn.hex(byte, 2, put::u8, 1),
        Mode::wide if wide => return insn.hex(word, 4, put::le16, 1),
        Mode::wide => return insn.hex(byte, 2, put::u8, 1),
        Mode::dp => ("D", "", ")"),
        Mode::dpx => ("D", "", " + X)"),
        Mode::dpy => ("D", "", " + Y)"),
        Mode::abs => ("B", "", ")"),
        Mode::abx => ("B", "", " + X)"),
        Mode::aby => ("B", "", " + Y)"),
        Mode::lng => ("U", "", ")"),
        Mode::lnx => ("U", "", " + X)"),
        Mode::izx => ("B", "D16(", " + X))"),
        Mode::izy => ("B", "D16(", ") + Y)"),
        Mode::izp => ("B", "D16(", "))"),
        Mode::ild => ("U", "D24(", "))"),
        Mode::ily => ("U", "D24(", ") + Y)"),
        Mode::sr => ("U", "S + ", ")"),
        Mode::isy => ("B", "U16(S + ", ") + Y)"),
        Mode::acc => {
            insn.push(if wide { "A" } else { "AL" });
            return;
        }
        _ => return,
    };
    insn.push(kind).push(size).push(before);
    match mode {
        Mode::abs | Mode::abx | Mode::aby => insn.hex(word, 4, put::le16, 1),
        Mode::lng | Mode::lnx => insn.hex(long, 6, put::le24, 1),
        _ => insn.hex(byte, 2, put::u8, 1),
    }
    insn.push(after);
}

impl Isa for W65816 {
    fn name(&self) -> &'static str {
        "w65816"
    }

    fn header(&self) -> &'static str {
        include_str!("code/w65816.h")
    }

    fn read(&self, bytes: &[u8], at: u32, mode: u8, live: u16) -> Option<Insn> {
        let opcode = *bytes.first()?;
        let (what, how) = ops()[usize::from(opcode)];
        let len = length(opcode, mode);
        if bytes.len() < len {
            return None;
        }
        let mut i = Insn { len, mode, target_mode: mode, ..Insn::default() };
        let loud = |mask: u8| live & u16::from(mask) != 0;
        let nz = u16::from(N | Z);
        let told = if loud(N | Z) { Some(()) } else { None };
        let (a_wide, x_wide) = (mode & 1 == 0, mode & 2 == 0);
        let wide = if what.of_index() { x_wide } else { a_wide };
        let a = if a_wide { "A" } else { "AL" };
        let (x, y) = if x_wide { ("X", "Y") } else { ("XL", "YL") };
        let ways = if wide { "NZ16(" } else { "NZ8(" };
        let place = |i: &mut Insn| operand(i, how, bytes, wide);
        let word = |n: usize| u32::from(u16::from_le_bytes([bytes[n], bytes[n + 1]]));
        // `R = value`, with the flags told where they are read.
        let load = |i: &mut Insn, register: &'static str, ways: &str, value: &dyn Fn(&mut Insn)| {
            i.push(register).push(" = ");
            if told.is_some() {
                i.push(ways);
            }
            value(i);
            if told.is_some() {
                i.push(")");
            }
            i.tells = Some(register);
            i.writes = nz;
        };
        let named = |name: &'static str| move |i: &mut Insn| _ = i.push(name);
        let step = |i: &mut Insn, sign: &str, value: &dyn Fn(&mut Insn)| {
            if told.is_some() {
                i.push(ways).push(sign);
                value(i);
                i.push(")");
            } else {
                value(i);
                i.push(sign);
            }
            i.writes = nz;
        };
        let change = |i: &mut Insn, operator: &str| {
            if told.is_some() {
                i.push(ways);
            }
            i.push(a).push(operator);
            place(i);
            if told.is_some() {
                i.push(")");
            }
            i.tells = Some(a);
            i.writes = nz;
        };
        let branch = |i: &mut Insn, cond: &str, flag: u8| {
            i.flow = Flow::Goto;
            i.cond = (!cond.is_empty()).then(|| cond.to_owned());
            i.reads = u16::from(flag);
            i.target = Some(at & 0xff_0000 | at.wrapping_add(2).wrapping_add(bytes[1] as i8 as u32) & 0xffff);
            i.holes.push(Hole { put: put::rel8, at: 1 });
        };
        let around = |i: &mut Insn, function: &str| {
            i.push(function).push("(");
            place(i);
            i.push(")");
        };
        let sized = |name: &str| format!("{name}{}", if wide { "16" } else { "8" });
        match what {
            Do::LDA => load(&mut i, a, ways, &place),
            Do::LDX => load(&mut i, x, ways, &place),
            Do::LDY => load(&mut i, y, ways, &place),
            Do::TAX => load(&mut i, x, ways, &named(if x_wide { "A" } else { "AL" })),
            Do::TAY => load(&mut i, y, ways, &named(if x_wide { "A" } else { "AL" })),
            Do::TXA => load(&mut i, a, ways, &named(if a_wide { "X" } else { "XL" })),
            Do::TYA => load(&mut i, a, ways, &named(if a_wide { "Y" } else { "YL" })),
            Do::TXY => load(&mut i, y, ways, &named(x)),
            Do::TYX => load(&mut i, x, ways, &named(y)),
            Do::TSX => load(&mut i, x, ways, &named(if x_wide { "S" } else { "SL" })),
            Do::TDC => load(&mut i, "A", "NZ16(", &named("DP")),
            Do::TSC => load(&mut i, "A", "NZ16(", &named("S")),
            Do::PLA => load(&mut i, a, ways, &named(if a_wide { "PULL16()" } else { "PULL8()" })),
            Do::PLX => load(&mut i, x, ways, &named(if x_wide { "PULL16()" } else { "PULL8()" })),
            Do::PLY => load(&mut i, y, ways, &named(if x_wide { "PULL16()" } else { "PULL8()" })),
            Do::TCD | Do::PLD => {
                load(&mut i, "DP", "NZ16(", &named(if what == Do::TCD { "A" } else { "PULL16()" }));
                i.tells = None;
            }
            Do::PLB => {
                load(&mut i, "DB", "NZ8(", &named("PULL8()"));
                i.tells = None;
            }
            Do::TCS => _ = i.push("S = A"),
            Do::TXS => _ = i.push("S = X"),
            Do::STA => {
                place(&mut i);
                i.push(" = ").push(a);
            }
            Do::STX => {
                place(&mut i);
                i.push(" = ").push(x);
            }
            Do::STY => {
                place(&mut i);
                i.push(" = ").push(y);
            }
            Do::STZ => {
                place(&mut i);
                i.push(" = 0");
            }
            Do::AND => change(&mut i, " &= "),
            Do::ORA => change(&mut i, " |= "),
            Do::EOR => change(&mut i, " ^= "),
            Do::ADC | Do::SBC => {
                around(&mut i, &sized(if what == Do::ADC { "ADC" } else { "SBC" }));
                i.tells = Some(a);
                i.reads = u16::from(C);
                i.writes = u16::from(TOLD);
            }
            Do::CMP | Do::CPX | Do::CPY => {
                i.push("CMP(").push(match what {
                    Do::CMP => a,
                    Do::CPX => x,
                    _ => y,
                });
                i.push(", ");
                place(&mut i);
                i.push(")");
                i.writes = u16::from(N | Z | C);
            }
            Do::BIT => {
                around(&mut i, &sized(if how == Mode::wide { "BIT_Z" } else { "BIT" }));
                i.writes = u16::from(if how == Mode::wide { Z } else { N | V | Z });
            }
            Do::TSB | Do::TRB => {
                around(&mut i, if what == Do::TSB { "TSB" } else { "TRB" });
                i.writes = u16::from(Z);
            }
            Do::INC | Do::DEC => {
                step(&mut i, if what == Do::INC { "++" } else { "--" }, &place);
                i.tells = Some(a).filter(|_| how == Mode::acc);
            }
            Do::INX | Do::DEX => {
                step(&mut i, if what == Do::INX { "++" } else { "--" }, &named(x));
                i.tells = Some(x);
            }
            Do::INY | Do::DEY => {
                step(&mut i, if what == Do::INY { "++" } else { "--" }, &named(y));
                i.tells = Some(y);
            }
            Do::ASL | Do::LSR | Do::ROL | Do::ROR => {
                let (name, plain) = match what {
                    Do::ASL => ("ASL", " <<= 1"),
                    Do::LSR => ("LSR", " >>= 1"),
                    Do::ROL => ("ROL", ""),
                    _ => ("ROR", ""),
                };
                if plain.is_empty() || loud(N | Z | C) {
                    around(&mut i, name);
                } else {
                    place(&mut i);
                    i.push(plain);
                }
                i.tells = Some(a).filter(|_| how == Mode::acc);
                i.reads = if plain.is_empty() { u16::from(C) } else { 0 };
                i.writes = nz | u16::from(C);
            }
            Do::XBA => {
                i.push("SWAP_A()");
                i.writes = nz;
                i.tells = Some("AL");
            }
            Do::PHA => _ = i.push(if a_wide { "PUSH16(A)" } else { "PUSH8(AL)" }),
            Do::PHX => _ = i.push(if x_wide { "PUSH16(X)" } else { "PUSH8(XL)" }),
            Do::PHY => _ = i.push(if x_wide { "PUSH16(Y)" } else { "PUSH8(YL)" }),
            Do::PHB => _ = i.push("PUSH8(DB)"),
            Do::PHK => _ = i.push("PUSH8(PB)"),
            Do::PHD => _ = i.push("PUSH16(DP)"),
            Do::PHP => {
                i.push("PUSH8(FLAGS())");
                i.reads = u16::from(TOLD);
            }
            Do::PLP => {
                i.push("SET_FLAGS(PULL8())");
                i.writes = u16::from(TOLD);
            }
            Do::PEA => {
                i.push("PUSH16(").hex(word(1), 4, put::le16, 1);
                i.push(")");
            }
            Do::PEI => {
                i.push("PUSH16(D16(").hex(u32::from(bytes[1]), 2, put::u8, 1);
                i.push("))");
            }
            Do::PER => {
                i.push("PUSH16(HERE(").hex(at.wrapping_add(3).wrapping_add(word(1)) & 0xffff, 4, beside, 1);
                i.push("))");
            }
            Do::REP | Do::SEP => {
                i.push(if what == Do::REP { "REP(" } else { "SEP(" }).hex(u32::from(bytes[1]), 2, put::u8, 1);
                i.push(")");
                let both = bytes[1] >> 5 & 1 | bytes[1] >> 3 & 2;
                i.mode = if what == Do::REP { mode & !both } else { mode | both };
                i.writes = u16::from(bytes[1] & TOLD);
            }
            Do::XCE => {
                i.push("SWAP_CE()");
                (i.reads, i.writes) = (u16::from(C), u16::from(C));
            }
            Do::CLC | Do::SEC => {
                i.push(if what == Do::CLC { "C = 0" } else { "C = 1" });
                i.writes = u16::from(C);
            }
            Do::CLI => _ = i.push("I = 0"),
            Do::SEI => _ = i.push("I = 1"),
            Do::CLD => _ = i.push("DEC = 0"),
            Do::SED => _ = i.push("DEC = 1"),
            Do::CLV => {
                i.push("V = 0");
                i.writes = u16::from(V);
            }
            Do::NOP => _ = i.push("NOP()"),
            Do::WAI => _ = i.push("WAIT()"),
            Do::STP | Do::WDM | Do::BRK | Do::COP => {
                i.odd = true;
                if what == Do::STP {
                    i.push("STOP()");
                } else {
                    around(
                        &mut i,
                        match what {
                            Do::WDM => "WDM",
                            Do::BRK => "BRK",
                            _ => "COP",
                        },
                    );
                    i.reads = u16::from(TOLD);
                }
            }
            Do::MVN | Do::MVP => {
                i.push(if what == Do::MVN { "COPY(" } else { "COPY_DOWN(" }).hex(u32::from(bytes[1]), 2, put::u8, 1);
                i.push(", ").hex(u32::from(bytes[2]), 2, put::u8, 2);
                i.push(")");
            }
            Do::RTS => {
                i.push("return");
                i.flow = Flow::Back;
            }
            Do::RTL => {
                i.push("RETURN_LONG()");
                i.flow = Flow::Back;
            }
            Do::RTI => {
                i.push("RETURN_IRQ()");
                i.flow = Flow::Back;
                i.writes = 0xff;
            }
            Do::JMP | Do::JSR if how == Mode::abs => {
                i.flow = if what == Do::JMP { Flow::Goto } else { Flow::Call };
                i.target = Some(at & 0xff_0000 | word(1));
                i.holes.push(Hole { put: near, at: 1 });
            }
            Do::JML | Do::JSL if how == Mode::lng => {
                i.flow = if what == Do::JML { Flow::Goto } else { Flow::Call };
                i.target = Some(word(1) | u32::from(bytes[3]) << 16);
                i.holes.push(Hole { put: put::le24, at: 1 });
            }
            Do::JMP | Do::JML | Do::JSR | Do::JSL => {
                i.flow = if what == Do::JSR { Flow::Call } else { Flow::Out };
                i.push(match (what, how) {
                    (Do::JSR, _) => "CALL_TO(P16(",
                    (Do::JML, _) => "JUMP_TO(U24(",
                    (_, Mode::iax) => "JUMP_TO(P16(",
                    _ => "JUMP_TO(U16(",
                });
                i.hex(word(1), 4, put::le16, 1);
                i.push(if how == Mode::iax { " + X))" } else { "))" });
            }
            Do::BRL => {
                i.flow = Flow::Goto;
                i.target = Some(at & 0xff_0000 | at.wrapping_add(3).wrapping_add(word(1)) & 0xffff);
                i.holes.push(Hole { put: rel16, at: 1 });
            }
            Do::BRA => branch(&mut i, "", 0),
            Do::BCC => branch(&mut i, "!C", C),
            Do::BCS => branch(&mut i, "C", C),
            Do::BNE => branch(&mut i, "!Z", Z),
            Do::BEQ => branch(&mut i, "Z", Z),
            Do::BPL => branch(&mut i, "!N", N),
            Do::BMI => branch(&mut i, "N", N),
            Do::BVC => branch(&mut i, "!V", V),
            Do::BVS => branch(&mut i, "V", V),
        }
        Some(i)
    }

    fn shapes(&self) -> Vec<(Vec<u8>, u8)> {
        // The shorter jump first; of the two long ones the plain one.
        let mut all: Vec<(u8, u8)> = (0..=255).flat_map(|op| [0, 3, 1, 2].map(|mode| (op, mode))).collect();
        let rank = |op: u8| match op {
            0x4c => 1,
            0x82 => 2,
            0x22 | 0x5c => 3,
            _ => 0,
        };
        all.sort_by_key(|(op, _)| rank(*op));
        all.into_iter().map(|(op, mode)| (vec![op, 0, 0, 0], mode)).collect()
    }

    fn flags(&self) -> u16 {
        u16::from(TOLD)
    }

    fn zero_sign(&self) -> u16 {
        u16::from(N | Z)
    }

    fn tellers(&self) -> &'static [&'static str] {
        &["A", "AL", "X", "XL", "Y", "YL"]
    }

    fn told(&self) -> &'static [(&'static str, &'static str)] {
        &[("Z", "R == 0"), ("!Z", "R != 0"), ("N", "SIGNED(R) < 0"), ("!N", "SIGNED(R) >= 0")]
    }

    fn test(&self, register: &str) -> Option<String> {
        Some(format!("CMP({register}, {})", if register.len() == 2 { "0x00" } else { "0x0000" }))
    }

    fn compares(&self) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
        &[("CMP", &[("Z", "=="), ("!Z", "!="), ("C", ">="), ("!C", "<")])]
    }

    fn nop(&self) -> &'static [u8] {
        &[0xea]
    }
}

/// What the processor is wired to: each access is one of its cycles, and each `idle` too.
pub trait Bus {
    fn read(&mut self, at: u32) -> u8;
    fn write(&mut self, at: u32, value: u8);
    fn idle(&mut self);
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Core {
    pub a: u16,
    pub x: u16,
    pub y: u16,
    pub s: u16,
    pub d: u16,
    /// The data bank and the program's.
    pub db: u8,
    pub pb: u8,
    pub pc: u16,
    pub p: u8,
    /// It does as a 6502.
    pub old: bool,
    pub waiting: bool,
    pub stopped: bool,
}

/// An interrupt, by its vectors: the one of the processor's own mode and the old one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vector {
    Cop,
    Break,
    Nmi,
    Irq,
}

impl Core {
    pub fn mode(&self) -> u8 {
        self.p >> 5 & 1 | self.p >> 3 & 2
    }

    pub fn at(&self) -> u32 {
        u32::from(self.pb) << 16 | u32::from(self.pc)
    }

    pub fn reset(&mut self, bus: &mut dyn Bus) {
        *self = Self { s: 0x1ff, p: M | X | I, old: true, ..Self::default() };
        let low = bus.read(0xfffc);
        self.pc = u16::from_le_bytes([low, bus.read(0xfffd)]);
    }

    fn fetch(&mut self, bus: &mut dyn Bus) -> u8 {
        let value = bus.read(self.at());
        self.pc = self.pc.wrapping_add(1);
        value
    }

    fn fetch16(&mut self, bus: &mut dyn Bus) -> u16 {
        let low = self.fetch(bus);
        u16::from_le_bytes([low, self.fetch(bus)])
    }

    /// Two bytes in the first bank.
    fn low16(bus: &mut dyn Bus, at: u16) -> u16 {
        let low = bus.read(u32::from(at));
        u16::from_le_bytes([low, bus.read(u32::from(at.wrapping_add(1)))])
    }

    fn low24(bus: &mut dyn Bus, at: u16) -> u32 {
        let low = Self::low16(bus, at);
        u32::from(low) | u32::from(bus.read(u32::from(at.wrapping_add(2)))) << 16
    }

    fn push(&mut self, bus: &mut dyn Bus, value: u8) {
        bus.write(u32::from(self.s), value);
        self.s = self.s.wrapping_sub(1);
        if self.old {
            self.s = self.s & 0xff | 0x100;
        }
    }

    fn pull(&mut self, bus: &mut dyn Bus) -> u8 {
        self.s = self.s.wrapping_add(1);
        if self.old {
            self.s = self.s & 0xff | 0x100;
        }
        bus.read(u32::from(self.s))
    }

    fn push16(&mut self, bus: &mut dyn Bus, value: u16) {
        self.push(bus, (value >> 8) as u8);
        self.push(bus, value as u8);
    }

    fn pull16(&mut self, bus: &mut dyn Bus) -> u16 {
        let low = self.pull(bus);
        u16::from_le_bytes([low, self.pull(bus)])
    }

    fn set_p(&mut self, p: u8) {
        self.p = if self.old { p | M | X } else { p };
        if self.p & X != 0 {
            self.x &= 0xff;
            self.y &= 0xff;
        }
    }

    pub fn interrupt(&mut self, bus: &mut dyn Bus, which: Vector) {
        self.waiting = false;
        if !self.old {
            self.push(bus, self.pb);
        }
        self.push16(bus, self.pc);
        self.push(bus, if self.old && which != Vector::Break { self.p & !X } else { self.p });
        let at = match (which, self.old) {
            (Vector::Cop, false) => 0xffe4,
            (Vector::Break, false) => 0xffe6,
            (Vector::Nmi, false) => 0xffea,
            (Vector::Irq, false) => 0xffee,
            (Vector::Cop, true) => 0xfff4,
            (Vector::Nmi, true) => 0xfffa,
            _ => 0xfffe,
        };
        self.p = self.p & !D | I;
        self.pb = 0;
        self.pc = Self::low16(bus, at);
    }

    /// A value of one or two bytes from a place; what is past the end of a bank is in the next one.
    fn get(&self, bus: &mut dyn Bus, at: u32, wide: bool) -> u16 {
        let low = bus.read(at & 0xff_ffff);
        u16::from_le_bytes([low, if wide { bus.read(at.wrapping_add(1) & 0xff_ffff) } else { 0 }])
    }

    fn put(&self, bus: &mut dyn Bus, at: u32, wide: bool, value: u16) {
        bus.write(at & 0xff_ffff, value as u8);
        if wide {
            bus.write(at.wrapping_add(1) & 0xff_ffff, (value >> 8) as u8);
        }
    }

    fn direct(&mut self, bus: &mut dyn Bus, more: u16) -> u16 {
        let byte = self.fetch(bus);
        if self.d & 0xff != 0 {
            bus.idle();
        }
        if self.old && self.d & 0xff == 0 && more > 0 {
            return self.d | (u16::from(byte) + more) & 0xff;
        }
        self.d.wrapping_add(u16::from(byte)).wrapping_add(more)
    }

    /// Where an operand is. `writes` is whether it costs the cycle of a carry that may not come.
    fn place(&mut self, bus: &mut dyn Bus, how: Mode, writes: bool) -> u32 {
        let bank = u32::from(self.db) << 16;
        let (x, y) = (self.x, self.y);
        let index = |bus: &mut dyn Bus, base: u32, by: u16| {
            if writes || self.p & X == 0 || base & 0xff00 != base.wrapping_add(u32::from(by)) & 0xff00 {
                bus.idle();
            }
            base.wrapping_add(u32::from(by))
        };
        match how {
            Mode::dp => u32::from(self.direct(bus, 0)),
            Mode::dpx | Mode::dpy => {
                let at = self.direct(bus, if how == Mode::dpx { x } else { y });
                bus.idle();
                u32::from(at)
            }
            Mode::abs => bank | u32::from(self.fetch16(bus)),
            Mode::abx | Mode::aby => {
                let low = bus.read(u32::from(self.pb) << 16 | u32::from(self.pc));
                let high = bus.read(u32::from(self.pb) << 16 | u32::from(self.pc.wrapping_add(1)));
                let at = index(bus, bank | u32::from(u16::from_le_bytes([low, high])), if how == Mode::abx { x } else { y });
                self.pc = self.pc.wrapping_add(2);
                at
            }
            Mode::lng | Mode::lnx => {
                let low = u32::from(self.fetch16(bus));
                let at = low | u32::from(self.fetch(bus)) << 16;
                if how == Mode::lnx { at + u32::from(x) } else { at }
            }
            Mode::izx => {
                let at = self.direct(bus, x);
                bus.idle();
                bank | u32::from(Self::low16(bus, at))
            }
            Mode::izp | Mode::izy => {
                let at = self.direct(bus, 0);
                let base = bank | u32::from(Self::low16(bus, at));
                if how == Mode::izp {
                    return base;
                }
                if writes || self.p & X == 0 || base & 0xff00 != base.wrapping_add(u32::from(y)) & 0xff00 {
                    bus.idle();
                }
                base.wrapping_add(u32::from(y))
            }
            Mode::ild | Mode::ily => {
                let at = self.direct(bus, 0);
                let base = Self::low24(bus, at);
                if how == Mode::ild { base } else { base.wrapping_add(u32::from(y)) }
            }
            _ => {
                let at = self.s.wrapping_add(u16::from(self.fetch(bus)));
                bus.idle();
                if how == Mode::sr {
                    return u32::from(at);
                }
                let base = bank | u32::from(Self::low16(bus, at));
                bus.idle();
                base.wrapping_add(u32::from(y))
            }
        }
    }

    fn told(&mut self, value: u16, wide: bool) {
        let (zero, sign) = if wide { (value == 0, value >> 15) } else { (value as u8 == 0, value >> 7 & 1) };
        self.p = self.p & !(N | Z) | u8::from(zero) << 1 | (sign as u8) << 7;
    }

    fn set_a(&mut self, value: u16, wide: bool) {
        self.a = if wide { value } else { self.a & 0xff00 | value & 0xff };
        self.told(value, wide);
    }

    fn sum(&mut self, value: u16, wide: bool, minus: bool) {
        let (a, bits) = if wide { (self.a, 16) } else { (self.a & 0xff, 8) };
        let mask = if wide { 0xffff } else { 0xffu32 };
        let value = u32::from(if minus { !value } else { value }) & mask;
        let mut carry = u32::from(self.p & C);
        let mut out = 0;
        if self.p & D == 0 {
            out = u32::from(a) + value + carry;
        } else {
            for shift in (0..bits).step_by(4) {
                let mut digit = (u32::from(a) >> shift & 15) + (value >> shift & 15) + carry;
                if shift + 4 == bits {
                    // The overflow is that of the last digit before it is put right.
                    let whole = out | digit << shift;
                    let over = !(u32::from(a) ^ value) & (u32::from(a) ^ whole) & 1 << (bits - 1);
                    self.p = self.p & !V | if over != 0 { V } else { 0 };
                }
                if minus {
                    carry = u32::from(digit > 15);
                    if carry == 0 {
                        digit = digit.wrapping_sub(6);
                    }
                } else {
                    if digit > 9 {
                        digit += 6;
                    }
                    carry = u32::from(digit > 15);
                }
                out |= (digit & 15) << shift;
            }
            out |= carry << bits;
        }
        if self.p & D == 0 {
            let over = !(u32::from(a) ^ value) & (u32::from(a) ^ out) & 1 << (bits - 1);
            self.p = self.p & !V | if over != 0 { V } else { 0 };
        }
        self.p = self.p & !C | (out >> bits & 1) as u8;
        self.set_a((out & mask) as u16, wide);
    }

    fn compare(&mut self, register: u16, value: u16, wide: bool) {
        let (register, value) = if wide { (register, value) } else { (register & 0xff, value & 0xff) };
        self.p = self.p & !C | u8::from(register >= value);
        self.told(register.wrapping_sub(value), wide);
    }

    /// What an instruction makes of a place's value.
    fn change(&mut self, what: Do, value: u16, wide: bool) -> u16 {
        let top = if wide { 15 } else { 7 };
        let carry = u16::from(self.p & C);
        let (new, out) = match what {
            Do::ASL => (value << 1, value >> top & 1),
            Do::ROL => (value << 1 | carry, value >> top & 1),
            Do::LSR => (value >> 1, value & 1),
            Do::ROR => (value >> 1 | carry << top, value & 1),
            Do::INC => (value.wrapping_add(1), carry),
            Do::DEC => (value.wrapping_sub(1), carry),
            _ => {
                let a = if wide { self.a } else { self.a & 0xff };
                self.p = self.p & !Z | u8::from(value & a == 0) << 1;
                return if what == Do::TSB { value | a } else { value & !a };
            }
        };
        let new = if wide { new } else { new & 0xff };
        self.p = self.p & !C | out as u8;
        self.told(new, wide);
        new
    }

    fn branch(&mut self, bus: &mut dyn Bus, taken: bool) {
        let away = self.fetch(bus);
        if taken {
            bus.idle();
            let to = self.pc.wrapping_add(away as i8 as u16);
            if self.old && to & 0xff00 != self.pc & 0xff00 {
                bus.idle();
            }
            self.pc = to;
        }
    }

    /// Runs an instruction.
    pub fn step(&mut self, bus: &mut dyn Bus) {
        if self.waiting || self.stopped {
            bus.idle();
            return;
        }
        let opcode = self.fetch(bus);
        let (what, how) = ops()[usize::from(opcode)];
        let (a_wide, x_wide) = (self.p & M == 0, self.p & X == 0);
        let wide = if what.of_index() { x_wide } else { a_wide };
        match what {
            Do::ORA | Do::AND | Do::EOR | Do::ADC | Do::SBC | Do::CMP | Do::LDA | Do::LDX | Do::LDY | Do::CPX | Do::CPY | Do::BIT => {
                let value = if how == Mode::wide {
                    let low = self.fetch(bus);
                    u16::from_le_bytes([low, if wide { self.fetch(bus) } else { 0 }])
                } else {
                    let at = self.place(bus, how, false);
                    // Only the last bytes of the first bank come round to its start.
                    if matches!(how, Mode::dp | Mode::dpx | Mode::dpy | Mode::sr) && wide {
                        Self::low16(bus, at as u16)
                    } else {
                        self.get(bus, at, wide)
                    }
                };
                match what {
                    Do::ORA => self.set_a(self.a | value, wide),
                    Do::AND => self.set_a(self.a & value, wide),
                    Do::EOR => self.set_a(self.a ^ value, wide),
                    Do::LDA => self.set_a(value, wide),
                    Do::ADC => self.sum(value, wide, false),
                    Do::SBC => self.sum(value, wide, true),
                    Do::CMP => self.compare(self.a, value, wide),
                    Do::CPX => self.compare(self.x, value, wide),
                    Do::CPY => self.compare(self.y, value, wide),
                    Do::LDX => {
                        self.x = value;
                        self.told(value, wide);
                    }
                    Do::LDY => {
                        self.y = value;
                        self.told(value, wide);
                    }
                    _ => {
                        let a = if wide { self.a } else { self.a & 0xff };
                        self.p = self.p & !Z | u8::from(a & value == 0) << 1;
                        if how != Mode::wide {
                            let top = (value >> if wide { 8 } else { 0 }) as u8;
                            self.p = self.p & !(N | V) | top & (N | V);
                        }
                    }
                }
            }
            Do::STA | Do::STX | Do::STY | Do::STZ => {
                let at = self.place(bus, how, true);
                let value = match what {
                    Do::STA => self.a,
                    Do::STX => self.x,
                    Do::STY => self.y,
                    _ => 0,
                };
                if wide && matches!(how, Mode::dp | Mode::dpx | Mode::dpy | Mode::sr) {
                    bus.write(at, value as u8);
                    bus.write((at + 1) & 0xffff, (value >> 8) as u8);
                } else {
                    self.put(bus, at, wide, value);
                }
            }
            Do::ASL | Do::ROL | Do::LSR | Do::ROR | Do::INC | Do::DEC | Do::TSB | Do::TRB => {
                if how == Mode::acc {
                    bus.idle();
                    let value = if wide { self.a } else { self.a & 0xff };
                    let new = self.change(what, value, wide);
                    self.a = if wide { new } else { self.a & 0xff00 | new };
                } else {
                    let at = self.place(bus, how, true);
                    let value = self.get(bus, at, wide);
                    bus.idle();
                    let new = self.change(what, value, wide);
                    self.put(bus, at, wide, new);
                }
            }
            Do::BPL => self.branch(bus, self.p & N == 0),
            Do::BMI => self.branch(bus, self.p & N != 0),
            Do::BVC => self.branch(bus, self.p & V == 0),
            Do::BVS => self.branch(bus, self.p & V != 0),
            Do::BCC => self.branch(bus, self.p & C == 0),
            Do::BCS => self.branch(bus, self.p & C != 0),
            Do::BNE => self.branch(bus, self.p & Z == 0),
            Do::BEQ => self.branch(bus, self.p & Z != 0),
            Do::BRA => self.branch(bus, true),
            Do::BRL => {
                let away = self.fetch16(bus);
                bus.idle();
                self.pc = self.pc.wrapping_add(away);
            }
            Do::JMP => {
                let at = self.fetch16(bus);
                self.pc = match how {
                    Mode::abs => at,
                    Mode::ind => Self::low16(bus, at),
                    _ => {
                        bus.idle();
                        self.pointer(bus, at)
                    }
                };
            }
            Do::JML => {
                let at = self.fetch16(bus);
                if how == Mode::lng {
                    self.pb = self.fetch(bus);
                    self.pc = at;
                } else {
                    let to = Self::low24(bus, at);
                    (self.pb, self.pc) = ((to >> 16) as u8, to as u16);
                }
            }
            Do::JSR => {
                let at = self.fetch16(bus);
                bus.idle();
                self.push16(bus, self.pc.wrapping_sub(1));
                self.pc = if how == Mode::abs { at } else { self.pointer(bus, at) };
            }
            Do::JSL => {
                let to = self.fetch16(bus);
                self.push(bus, self.pb);
                bus.idle();
                let bank = self.fetch(bus);
                self.push16(bus, self.pc.wrapping_sub(1));
                (self.pb, self.pc) = (bank, to);
            }
            Do::RTS => {
                bus.idle();
                bus.idle();
                self.pc = self.pull16(bus).wrapping_add(1);
                bus.idle();
            }
            Do::RTL => {
                bus.idle();
                bus.idle();
                self.pc = self.pull16(bus).wrapping_add(1);
                self.pb = self.pull(bus);
            }
            Do::RTI => {
                bus.idle();
                bus.idle();
                let p = self.pull(bus);
                self.set_p(p);
                self.pc = self.pull16(bus);
                if !self.old {
                    self.pb = self.pull(bus);
                }
            }
            Do::BRK | Do::COP => {
                self.fetch(bus);
                self.interrupt(bus, if what == Do::BRK { Vector::Break } else { Vector::Cop });
            }
            Do::WDM => _ = self.fetch(bus),
            Do::PHA | Do::PHX | Do::PHY => {
                bus.idle();
                let value = match what {
                    Do::PHA => self.a,
                    Do::PHX => self.x,
                    _ => self.y,
                };
                if wide {
                    self.push(bus, (value >> 8) as u8);
                }
                self.push(bus, value as u8);
            }
            Do::PLA | Do::PLX | Do::PLY => {
                bus.idle();
                bus.idle();
                let low = self.pull(bus);
                let value = u16::from_le_bytes([low, if wide { self.pull(bus) } else { 0 }]);
                match what {
                    Do::PLA => return self.set_a(value, wide),
                    Do::PLX => self.x = value,
                    _ => self.y = value,
                }
                self.told(value, wide);
            }
            Do::PHB | Do::PHK | Do::PHP => {
                bus.idle();
                self.push(
                    bus,
                    match what {
                        Do::PHB => self.db,
                        Do::PHK => self.pb,
                        _ => self.p,
                    },
                );
            }
            Do::PHD => {
                bus.idle();
                self.push16(bus, self.d);
            }
            Do::PLB => {
                bus.idle();
                bus.idle();
                self.db = self.pull(bus);
                self.told(u16::from(self.db), false);
            }
            Do::PLP => {
                bus.idle();
                bus.idle();
                let p = self.pull(bus);
                self.set_p(p);
            }
            Do::PLD => {
                bus.idle();
                bus.idle();
                self.d = self.pull16(bus);
                self.told(self.d, true);
            }
            Do::PEA => {
                let value = self.fetch16(bus);
                self.push16(bus, value);
            }
            Do::PEI => {
                let at = self.direct(bus, 0);
                let value = Self::low16(bus, at);
                self.push16(bus, value);
            }
            Do::PER => {
                let away = self.fetch16(bus);
                bus.idle();
                self.push16(bus, self.pc.wrapping_add(away));
            }
            Do::REP | Do::SEP => {
                let bits = self.fetch(bus);
                bus.idle();
                self.set_p(if what == Do::REP { self.p & !bits } else { self.p | bits });
            }
            Do::XCE => {
                bus.idle();
                let carry = self.p & C != 0;
                self.p = self.p & !C | u8::from(self.old);
                self.old = carry;
                if carry {
                    self.s = self.s & 0xff | 0x100;
                    self.set_p(self.p);
                }
            }
            Do::XBA => {
                bus.idle();
                bus.idle();
                self.a = self.a.swap_bytes();
                self.told(self.a, false);
            }
            Do::MVN | Do::MVP => {
                self.db = self.fetch(bus);
                let from = self.fetch(bus);
                let value = bus.read(u32::from(from) << 16 | u32::from(self.x));
                bus.write(u32::from(self.db) << 16 | u32::from(self.y), value);
                bus.idle();
                bus.idle();
                let by = if what == Do::MVN { 1 } else { 0xffff };
                let mask = if x_wide { 0xffff } else { 0xff };
                self.x = self.x.wrapping_add(by) & mask;
                self.y = self.y.wrapping_add(by) & mask;
                self.a = self.a.wrapping_sub(1);
                if self.a != 0xffff {
                    self.pc = self.pc.wrapping_sub(3);
                }
            }
            Do::WAI => self.waiting = true,
            Do::STP => self.stopped = true,
            _ => {
                bus.idle();
                self.within(what, wide);
            }
        }
    }

    /// The two bytes at an address of the program's bank and `X`.
    fn pointer(&self, bus: &mut dyn Bus, at: u16) -> u16 {
        let at = at.wrapping_add(self.x);
        let bank = u32::from(self.pb) << 16;
        let low = bus.read(bank | u32::from(at));
        u16::from_le_bytes([low, bus.read(bank | u32::from(at.wrapping_add(1)))])
    }

    /// What only moves between the registers.
    fn within(&mut self, what: Do, wide: bool) {
        let low = |v: u16| if wide { v } else { v & 0xff };
        match what {
            Do::CLC => self.p &= !C,
            Do::SEC => self.p |= C,
            Do::CLI => self.p &= !I,
            Do::SEI => self.p |= I,
            Do::CLD => self.p &= !D,
            Do::SED => self.p |= D,
            Do::CLV => self.p &= !V,
            Do::TCD => {
                self.d = self.a;
                self.told(self.a, true);
            }
            Do::TDC => self.set_a(self.d, true),
            Do::TSC => self.set_a(self.s, true),
            Do::TCS | Do::TXS => {
                self.s = if what == Do::TCS { self.a } else { self.x };
                if self.old {
                    self.s = self.s & 0xff | 0x100;
                }
            }
            Do::TXA => self.set_a(self.x, wide),
            Do::TYA => self.set_a(self.y, wide),
            Do::TAX | Do::TSX | Do::TYX | Do::INX | Do::DEX => {
                self.x = low(match what {
                    Do::TAX => self.a,
                    Do::TSX => self.s,
                    Do::TYX => self.y,
                    Do::INX => self.x.wrapping_add(1),
                    _ => self.x.wrapping_sub(1),
                });
                self.told(self.x, wide);
            }
            Do::TAY | Do::TXY | Do::INY | Do::DEY => {
                self.y = low(match what {
                    Do::TAY => self.a,
                    Do::TXY => self.x,
                    Do::INY => self.y.wrapping_add(1),
                    _ => self.y.wrapping_sub(1),
                });
                self.told(self.y, wide);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_instruction_reads_back() {
        let table = table();
        for (mut bytes, mode) in W65816.shapes() {
            bytes[1..].copy_from_slice(&[0x34, 0x12, 0x7e]);
            for live in W65816.lives() {
                let Some(insn) = table.isa.read(&bytes, 0x80_4000, mode, *live) else { continue };
                let made = table.make("", insn.flow, insn.cond.as_deref(), &insn.text, insn.target, 0x80_4000);
                assert!(made.iter().any(|m| m.bytes == bytes[..insn.len]), "{bytes:02x?} {insn:?} {made:?}");
            }
        }
    }
}
