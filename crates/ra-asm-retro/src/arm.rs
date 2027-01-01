//! The ARM7TDMI: the processor of the Game Boy Advance, with its two instruction sets. ARM has 32
//! bits an instruction and a condition in each; THUMB has 16 and is what most of a cartridge is in.
//!
//! The statements name the registers `r0` to `r14`, and `sp` where an instruction of THUMB can
//! mean no other. What the program counter gives an instruction is the address it stands for,
//! `HERE(0x08000108)`: the C has no other way to know where it is. A load is `M32(address)` and a
//! store is `SET32(address, value)`, apart because a load from an address that is not a whole
//! number of words turns what it reads. The mode of an instruction is 1 for THUMB.

use std::sync::LazyLock;

use crate::code::isa::{Flow, Hole, Insn, Isa, Table, key};

const N: u16 = 8;
const Z: u16 = 4;
const C: u16 = 2;
const V: u16 = 1;
const ALL: u16 = 15;

/// The mode of an instruction of THUMB.
pub const THUMB: u8 = 1;

static REGS: [&str; 16] = ["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];

/// The conditions in the order of their numbers, with the flags each reads.
const CONDS: [(&str, u16); 14] = [
    ("Z", Z),
    ("!Z", Z),
    ("C", C),
    ("!C", C),
    ("N", N),
    ("!N", N),
    ("V", V),
    ("!V", V),
    ("C && !Z", C | Z),
    ("!C || Z", C | Z),
    ("N == V", N | V),
    ("N != V", N | V),
    ("!Z && N == V", N | Z | V),
    ("Z || N != V", N | Z | V),
];

fn get(bytes: &[u8]) -> u32 {
    if bytes.len() >= 4 {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    } else {
        u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))
    }
}

fn set(bytes: &mut [u8], word: u32) {
    let size = if bytes.len() >= 4 { 4 } else { 2 };
    bytes[..size].copy_from_slice(&word.to_le_bytes()[..size]);
}

/// Sets `count` bits of the instruction from its bit `at` on.
fn bits(bytes: &mut [u8], at: usize, count: u32, value: u32) {
    let mask = ((1u32 << count) - 1) << at;
    set(bytes, get(bytes) & !mask | value << at & mask);
}

/// The fields of the instructions. Where one is in the word is its `at`, counted in bits.
mod puts {
    use super::bits;

    /// A register that is not the program counter, which every instruction says otherwise.
    pub(super) fn reg(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bits(bytes, at, 4, value);
        value < 15
    }

    /// One of the eight that all of THUMB can name.
    pub(super) fn low(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bits(bytes, at, 3, value);
        value < 8
    }

    /// The register THUMB has in two pieces.
    pub(super) fn split(value: u32, bytes: &mut [u8], _: usize, _: u32) -> bool {
        bits(bytes, 0, 3, value);
        bits(bytes, 7, 1, value >> 3);
        value < 15
    }

    /// Eight bits turned by an even count, as an assembler finds them: the least turn that does.
    pub(super) fn turned(value: u32, bytes: &mut [u8], _: usize, _: u32) -> bool {
        (0..16).any(|turn| {
            let eight = value.rotate_left(turn * 2);
            if eight < 0x100 {
                bits(bytes, 0, 12, turn << 8 | eight);
            }
            eight < 0x100
        })
    }

    /// How far a shift goes, which is not by nothing.
    pub(super) fn amount(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bits(bytes, at, 5, value);
        (1..32).contains(&value)
    }

    pub(super) fn some12(value: u32, bytes: &mut [u8], _: usize, _: u32) -> bool {
        bits(bytes, 0, 12, value);
        (1..0x1000).contains(&value)
    }

    pub(super) fn any12(value: u32, bytes: &mut [u8], _: usize, _: u32) -> bool {
        bits(bytes, 0, 12, value);
        value < 0x1000
    }

    /// Eight bits in two halves with four others between.
    pub(super) fn any8(value: u32, bytes: &mut [u8], _: usize, _: u32) -> bool {
        bits(bytes, 0, 4, value);
        bits(bytes, 8, 4, value >> 4);
        value < 0x100
    }

    pub(super) fn some8(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
        any8(value, bytes, at, here) && value != 0
    }

    pub(super) fn four(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bits(bytes, at, 4, value);
        value < 16
    }

    pub(super) fn three(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bits(bytes, at, 3, value);
        value < 8
    }

    pub(super) fn eight(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bits(bytes, at, 8, value);
        value < 0x100
    }

    pub(super) fn sixteen(value: u32, bytes: &mut [u8], _: usize, _: u32) -> bool {
        bits(bytes, 0, 16, value);
        value < 0x1_0000
    }

    pub(super) fn call24(value: u32, bytes: &mut [u8], _: usize, _: u32) -> bool {
        bits(bytes, 0, 24, value);
        value < 0x100_0000
    }

    /// A number of `BITS` bits that is counted in units of `BY`.
    pub(super) fn scaled<const BITS: u32, const BY: u32>(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bits(bytes, at, BITS, value / BY);
        value.is_multiple_of(BY) && value / BY < 1 << BITS
    }

    pub(super) fn some_scaled<const BITS: u32, const BY: u32>(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
        scaled::<BITS, BY>(value, bytes, at, here) && value != 0
    }

    /// Where a branch of ARM goes.
    pub(super) fn jump24(value: u32, bytes: &mut [u8], _: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(8)) as i32;
        bits(bytes, 0, 24, (away >> 2) as u32);
        away & 3 == 0 && (-(1 << 25)..1 << 25).contains(&away)
    }

    /// The address of a word near the instruction, before it or after.
    pub(super) fn near12(value: u32, bytes: &mut [u8], _: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(8)) as i32;
        bits(bytes, 23, 1, u32::from(away >= 0));
        bits(bytes, 0, 12, away.unsigned_abs());
        away.unsigned_abs() < 0x1000
    }

    pub(super) fn near8(value: u32, bytes: &mut [u8], _: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(8)) as i32;
        bits(bytes, 23, 1, u32::from(away >= 0));
        any8(away.unsigned_abs(), bytes, 0, here)
    }

    /// An address that is the instruction's own and something added, or taken off.
    pub(super) fn after(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
        turned(value.wrapping_sub(here.wrapping_add(8)), bytes, at, here)
    }

    pub(super) fn before(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
        turned(here.wrapping_add(8).wrapping_sub(value), bytes, at, here)
    }

    /// What the program counter gives an instruction, which no field says.
    pub(super) fn here8(value: u32, _: &mut [u8], _: usize, here: u32) -> bool {
        value == here.wrapping_add(8)
    }

    pub(super) fn here4(value: u32, _: &mut [u8], _: usize, here: u32) -> bool {
        value == here.wrapping_add(4)
    }

    /// The instruction of ARM that follows one of THUMB.
    pub(super) fn next_word(value: u32, _: &mut [u8], _: usize, here: u32) -> bool {
        value == here.wrapping_add(4) & !3
    }

    /// Where the branches of THUMB go.
    pub(super) fn hop8(value: u32, bytes: &mut [u8], _: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(4)) as i32;
        bits(bytes, 0, 8, (away >> 1) as u32);
        away & 1 == 0 && (-256..256).contains(&away)
    }

    pub(super) fn hop11(value: u32, bytes: &mut [u8], _: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(4)) as i32;
        bits(bytes, 0, 11, (away >> 1) as u32);
        away & 1 == 0 && (-2048..2048).contains(&away)
    }

    /// A call of THUMB, which is two instructions.
    pub(super) fn call22(value: u32, bytes: &mut [u8], _: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(4)) as i32;
        let high = 0xf000 | (away >> 12) as u16 & 0x7ff;
        let low = 0xf800 | (away >> 1) as u16 & 0x7ff;
        bytes[..2].copy_from_slice(&high.to_le_bytes());
        bytes[2..4].copy_from_slice(&low.to_le_bytes());
        away & 1 == 0 && (-(1 << 22)..1 << 22).contains(&away)
    }

    /// Its first half alone.
    pub(super) fn high22(value: u32, bytes: &mut [u8], _: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(4)) as i32;
        bits(bytes, 0, 11, (away >> 12) as u32);
        away & 0xfff == 0 && (-(1 << 22)..1 << 22).contains(&away)
    }

    /// The address of a word after an instruction of THUMB.
    pub(super) fn word8(value: u32, bytes: &mut [u8], _: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(4) & !3);
        bits(bytes, 0, 8, away >> 2);
        away & 3 == 0 && away < 0x400
    }
}

fn bit(word: u32, n: u32) -> bool {
    word >> n & 1 != 0
}

/// A register of an instruction of ARM, or the address that the program counter gives it.
fn reg(i: &mut Insn, n: u32, at: usize, here: u32) {
    if n == 15 {
        i.push("HERE(");
        i.hex(here.wrapping_add(8), 8, puts::here8, 0);
        i.push(")");
    } else {
        i.register("r", n, puts::reg, at);
    }
}

/// The second operand of an instruction of ARM, with the carry it shifts out if the statement
/// takes it. Gives whether there surely is such a carry.
fn operand(i: &mut Insn, w: u32, here: u32, carry: bool) -> Option<bool> {
    let c = if carry { "_C" } else { "" };
    if bit(w, 25) {
        let value = (w & 0xff).rotate_right((w >> 8 & 15) * 2);
        if carry {
            i.push("IMM_C(");
            i.hex(value, 8, puts::turned, 0);
            i.push(")");
        } else {
            i.hex(value, 8, puts::turned, 0);
        }
        return Some(w >> 8 & 15 != 0);
    }
    let (rm, kind, amount) = (w & 15, w >> 5 & 3, w >> 7 & 31);
    let name = ["LSL", "LSR", "ASR", "ROR"][kind as usize];
    if bit(w, 4) {
        if bit(w, 7) || rm == 15 {
            return None;
        }
        i.push(name).push(c).push("(");
        i.register("r", rm, puts::reg, 0);
        i.push(", ");
        i.register("r", w >> 8 & 15, puts::reg, 8);
        i.push(")");
        return Some(false);
    }
    match (kind, amount) {
        (0, 0) => {
            reg(i, rm, 0, here);
            return Some(false);
        }
        (0 | 1, 1..) if !carry => {
            i.push("(");
            reg(i, rm, 0, here);
            i.push(if kind == 0 { " << " } else { " >> " });
            i.hex(amount, 2, puts::amount, 7);
            i.push(")");
        }
        (3, 0) => {
            i.reads |= C;
            i.push("RRX").push(c).push("(");
            reg(i, rm, 0, here);
            i.push(")");
        }
        (_, 0) => {
            i.push(name).push("32").push(c).push("(");
            reg(i, rm, 0, here);
            i.push(")");
        }
        _ => {
            i.push(name).push(c).push("(");
            reg(i, rm, 0, here);
            i.push(", ");
            i.hex(amount, 2, puts::amount, 7);
            i.push(")");
        }
    }
    Some(true)
}

/// What an instruction of ARM works out, loud with the flags or quiet. Gives whether the carry is
/// surely one that was shifted out.
fn worked(i: &mut Insn, w: u32, here: u32, loud: bool) -> Option<bool> {
    let (op, rn) = (w >> 21 & 15, w >> 16 & 15);
    let n = |i: &mut Insn| reg(i, rn, 16, here);
    let two = |i: &mut Insn, first: bool, between: &str, carry: bool| -> Option<bool> {
        if first {
            n(i);
            i.push(between);
            operand(i, w, here, carry)
        } else {
            let sure = operand(i, w, here, carry)?;
            i.push(between);
            n(i);
            Some(sure)
        }
    };
    let called = |i: &mut Insn, name: &str, first: bool, carry: bool| -> Option<bool> {
        i.push(name).push("(");
        let sure = two(i, first, ", ", carry)?;
        i.push(")");
        Some(sure)
    };
    let logic = |i: &mut Insn, sign: &str| -> Option<bool> {
        if loud {
            i.push("LOGIC(");
            let sure = two(i, true, sign, true)?;
            i.push(")");
            Some(sure)
        } else {
            two(i, true, sign, false)
        }
    };
    match (op, loud) {
        (0, _) => logic(i, " & "),
        (1, _) => logic(i, " ^ "),
        (12, _) => logic(i, " | "),
        (14, _) => logic(i, " & ~"),
        (13 | 15, _) => {
            i.push(if loud { "LOGIC(" } else { "" }).push(if op == 15 { "~" } else { "" });
            let sure = operand(i, w, here, loud)?;
            i.push(if loud { ")" } else { "" });
            Some(sure)
        }
        (8, _) => called(i, "TST", true, true),
        (9, _) => called(i, "TEQ", true, true),
        (10, _) => called(i, "CMP", true, false),
        (11, _) => called(i, "CMN", true, false),
        (2, true) => called(i, "SUBS", true, false),
        (3, true) => called(i, "SUBS", false, false),
        (4, true) => called(i, "ADDS", true, false),
        (5, true) => called(i, "ADCS", true, false),
        (6, true) => called(i, "SBCS", true, false),
        (7, true) => called(i, "SBCS", false, false),
        (2, false) => two(i, true, " - ", false),
        (3, false) => two(i, false, " - ", false),
        (4, false) => two(i, true, " + ", false),
        (5, false) => two(i, true, " + ", false).inspect(|_| _ = i.push(" + C")),
        (6, false) => two(i, true, " - ", false).inspect(|_| _ = i.push(" - !C")),
        _ => two(i, false, " - ", false).inspect(|_| _ = i.push(" - !C")),
    }
}

/// An instruction of ARM that works on registers.
fn data(i: &mut Insn, w: u32, here: u32, live: u16) -> Option<()> {
    let (op, s, rn, rd) = (w >> 21 & 15, bit(w, 20), w >> 16 & 15, w >> 12 & 15);
    let test = (8..12).contains(&op);
    if test && !s || !bit(w, 25) && bit(w, 4) && (rn == 15 || rd == 15) {
        return None;
    }
    let logical = matches!(op, 0 | 1 | 8 | 9 | 12..);
    if matches!(op, 5..8) {
        i.reads |= C;
    }
    if rd == 15 && !test {
        match w & 0x0fff_ffff {
            0x01a0_f00e | 0x01b0_f00e => {
                i.flow = Flow::Back;
                i.push(if s { "RETURN_SWI()" } else { "RETURN_ARM()" });
            }
            _ if w & 0x0fff_f000 == 0x025e_f000 => {
                i.flow = Flow::Back;
                i.push("RETURN_IRQ(");
                operand(i, w, here, false)?;
                i.push(")");
            }
            _ => {
                i.flow = Flow::Out;
                i.push(if s { "GO_BACK(" } else { "GO(" });
                worked(i, w, here, false)?;
                i.push(")");
            }
        }
        return Some(());
    }
    // An address that is the instruction's own with something added.
    if !s && bit(w, 25) && rn == 15 && matches!(op, 2 | 4) {
        let value = (w & 0xff).rotate_right((w >> 8 & 15) * 2);
        let pc = here.wrapping_add(8);
        i.register("r", rd, puts::reg, 12);
        i.push(" = ");
        if op == 4 {
            i.hex(pc.wrapping_add(value), 8, puts::after, 0);
        } else {
            i.hex(pc.wrapping_sub(value), 8, puts::before, 0);
        }
        return Some(());
    }
    let may = match (s, logical) {
        (false, _) => 0,
        (true, true) => N | Z | C,
        (true, false) => ALL,
    };
    if !test {
        i.register("r", rd, puts::reg, 12);
        i.push(" = ");
        i.tells = s.then_some(REGS[rd as usize]);
    }
    let sure = worked(i, w, here, test || live & may != 0)?;
    i.writes = if logical && !sure { may & !C } else { may };
    Some(())
}

/// The address of a load or a store of ARM: the register, what is added to it, and whether the
/// register keeps the sum.
fn address(i: &mut Insn, w: u32, here: u32, half: bool) -> Option<()> {
    let (before, up, keeps, rn) = (bit(w, 24), bit(w, 23), bit(w, 21), w >> 16 & 15);
    let number = if half { bit(w, 22) } else { !bit(w, 25) };
    let value = if half { w >> 4 & 0xf0 | w & 15 } else { w & 0xfff };
    let offset = |i: &mut Insn, some: bool| -> Option<()> {
        if number {
            match (half, some) {
                (false, true) => i.hex(value, 3, puts::some12, 0),
                (false, false) => i.hex(value, 3, puts::any12, 0),
                (true, true) => i.hex(value, 2, puts::some8, 0),
                (true, false) => i.hex(value, 2, puts::any8, 0),
            }
        } else if w & 15 == 15 || !half && bit(w, 4) {
            return None;
        } else if half {
            i.register("r", w & 15, puts::reg, 0);
        } else {
            operand(i, w & !(1 << 25), here, false)?;
        }
        Some(())
    };
    match (before, keeps) {
        (true, false) if rn == 15 && number => {
            let pc = here.wrapping_add(8);
            let to = if up { pc.wrapping_add(value) } else { pc.wrapping_sub(value) };
            i.hex(to, 8, if half { puts::near8 } else { puts::near12 }, 0);
        }
        (true, false) if number && up && value == 0 => reg(i, rn, 16, here),
        (true, false) => {
            reg(i, rn, 16, here);
            i.push(if up { " + " } else { " - " });
            offset(i, up)?;
        }
        (false, true) => return None,
        _ if rn == 15 => return None,
        (true, true) => {
            i.push("(");
            i.register("r", rn, puts::reg, 16);
            i.push(if up { " += " } else { " -= " });
            offset(i, false)?;
            i.push(")");
        }
        (false, false) => {
            i.push(if up { "POST_ADD(" } else { "POST_SUB(" });
            i.register("r", rn, puts::reg, 16);
            i.push(", ");
            offset(i, false)?;
            i.push(")");
        }
    }
    Some(())
}

/// A load or a store of a word or a byte.
fn memory(i: &mut Insn, w: u32, here: u32) -> Option<()> {
    let (byte, load, rd) = (bit(w, 22), bit(w, 20), w >> 12 & 15);
    let size = if byte { "8(" } else { "32(" };
    match (load, rd) {
        (true, 15) if !byte => {
            // The word the stack has on top is where a function came from.
            i.flow = if w & 0x0fff_ffff == 0x049d_f004 { Flow::Back } else { Flow::Out };
            i.push("GO(M32(");
            address(i, w, here, false)?;
            i.push("))");
        }
        (_, 15) => return None,
        (true, _) => {
            i.register("r", rd, puts::reg, 12);
            i.push(" = M").push(size);
            address(i, w, here, false)?;
            i.push(")");
        }
        (false, _) => {
            i.push("SET").push(size);
            address(i, w, here, false)?;
            i.push(", ");
            i.register("r", rd, puts::reg, 12);
            i.push(")");
        }
    }
    Some(())
}

/// A load or a store of half a word, or a load of a byte with its sign.
fn half(i: &mut Insn, w: u32, here: u32) -> Option<()> {
    let rd = w >> 12 & 15;
    let name = match (bit(w, 20), w >> 5 & 3) {
        (true, 1) => "M16(",
        (true, 2) => "MS8(",
        (true, 3) => "MS16(",
        (false, 1) => "SET16(",
        _ => return None,
    };
    if rd == 15 {
        return None;
    }
    if bit(w, 20) {
        i.register("r", rd, puts::reg, 12);
        i.push(" = ").push(name);
        address(i, w, here, true)?;
    } else {
        i.push(name);
        address(i, w, here, true)?;
        i.push(", ");
        i.register("r", rd, puts::reg, 12);
    }
    i.push(")");
    Some(())
}

/// An instruction of ARM.
fn read_arm(bytes: &[u8], at: u32, live: u16) -> Option<Insn> {
    if bytes.len() < 4 || at & 3 != 0 {
        return None;
    }
    let w = get(&bytes[..4]);
    let mut insn = Insn { len: 4, odd: w == 0, ..Insn::default() };
    let i = &mut insn;
    match w >> 28 {
        14 => {}
        15 => return None,
        cond => {
            let (text, reads) = CONDS[cond as usize];
            i.cond = Some(text.to_owned());
            i.reads |= reads;
        }
    }
    let (rn, rd, rs, rm) = (w >> 16 & 15, w >> 12 & 15, w >> 8 & 15, w & 15);
    let r = |i: &mut Insn, n: u32, at: usize| i.register("r", n, puts::reg, at);
    match w >> 25 & 7 {
        0 | 1 if w & 0x0fff_fff0 == 0x012f_ff10 => match rm {
            14 => {
                i.flow = Flow::Back;
                i.push("RETURN()");
            }
            15 => return None,
            _ => {
                i.flow = Flow::Out;
                i.push("BX(");
                r(i, rm, 0);
                i.push(")");
            }
        },
        0 if w & 0x0fc0_00f0 == 0x90 => {
            // The product, and what is added to it: the fields of these are in another order.
            let (s, adds) = (bit(w, 20), bit(w, 21));
            if rn == 15 || rm == 15 || rs == 15 || rd == 15 {
                return None;
            }
            let loud = s && live & (N | Z) != 0;
            r(i, rn, 16);
            i.push(" = ").push(match (loud, adds) {
                (false, _) => "",
                (true, false) => "MULS(",
                (true, true) => "MLAS(",
            });
            r(i, rm, 0);
            i.push(if loud { ", " } else { " * " });
            r(i, rs, 8);
            if adds {
                i.push(if loud { ", " } else { " + " });
                r(i, rd, 12);
            }
            i.push(if loud { ")" } else { "" });
            if s {
                i.writes = N | Z;
                i.tells = Some(REGS[rn as usize]);
            }
        }
        0 if w & 0x0f80_00f0 == 0x0080_0090 => {
            let s = bit(w, 20);
            i.push(["UMULL", "UMLAL", "SMULL", "SMLAL"][(w >> 21 & 3) as usize]);
            i.push(if s && live & (N | Z) != 0 { "S(" } else { "(" });
            r(i, rd, 12);
            i.push(", ");
            r(i, rn, 16);
            i.push(", ");
            r(i, rm, 0);
            i.push(", ");
            r(i, rs, 8);
            i.push(")");
            i.writes = if s { N | Z } else { 0 };
        }
        0 if w & 0x0fb0_0ff0 == 0x0100_0090 => {
            r(i, rd, 12);
            i.push(if bit(w, 22) { " = SWPB(" } else { " = SWP(" });
            r(i, rn, 16);
            i.push(", ");
            r(i, rm, 0);
            i.push(")");
        }
        0 if w & 0x90 == 0x90 => half(i, w, at)?,
        0 if w & 0x0fbf_0fff == 0x010f_0000 => {
            r(i, rd, 12);
            i.push(if bit(w, 22) { " = SPSR()" } else { " = CPSR()" });
            i.reads |= ALL;
        }
        0 | 1 if w & 0x0db0_f000 == 0x0120_f000 => {
            // Which quarters of the status are written, and the value.
            i.push(if bit(w, 22) { "SET_SPSR(" } else { "SET_CPSR(" });
            i.hex(rn, 1, puts::four, 16);
            i.push(", ");
            if bit(w, 25) {
                i.hex((w & 0xff).rotate_right(rs * 2), 8, puts::turned, 0);
            } else if w & 0xff0 != 0 {
                return None;
            } else {
                r(i, rm, 0);
            }
            i.push(")");
            i.writes = if !bit(w, 22) && rn & 8 != 0 { ALL } else { 0 };
        }
        0 | 1 => data(i, w, at, live)?,
        3 if bit(w, 4) => return None,
        2 | 3 => memory(i, w, at)?,
        4 => {
            // All the registers of a list, to the memory or from it.
            if rn == 15 {
                return None;
            }
            let load = bit(w, 20);
            i.push(if bit(w, 22) { "USER_" } else { "" }).push(if load { "LDM" } else { "STM" });
            i.push(["DA", "IA", "DB", "IB"][(w >> 23 & 3) as usize]).push(if bit(w, 21) { "_W(" } else { "(" });
            r(i, rn, 16);
            i.push(", ");
            i.hex(w & 0xffff, 4, puts::sixteen, 0);
            i.push(")");
            if load && bit(w, 15) {
                i.flow = Flow::Back;
            }
        }
        5 => {
            i.flow = if bit(w, 24) { Flow::Call } else { Flow::Goto };
            i.target = Some(at.wrapping_add(8).wrapping_add(((w << 8) as i32 >> 6) as u32));
            i.holes.push(Hole { put: puts::jump24, at: 0 });
        }
        7 if bit(w, 24) => {
            i.push("SWI(");
            i.hex(w & 0xff_ffff, 6, puts::call24, 0);
            i.push(")");
        }
        _ => return None,
    }
    Some(insn)
}

/// An instruction of THUMB.
fn read_thumb(bytes: &[u8], at: u32, live: u16) -> Option<Insn> {
    if bytes.len() < 2 || at & 1 != 0 {
        return None;
    }
    let w = get(&bytes[..2]);
    let mut insn = Insn { len: 2, mode: THUMB, target_mode: THUMB, odd: w == 0, ..Insn::default() };
    let i = &mut insn;
    let low = |i: &mut Insn, at: usize| i.register("r", w >> at & 7, puts::low, at);
    let told = REGS[(w & 7) as usize];
    let eight = w & 0xff;
    match w >> 11 {
        kind @ 0..3 => {
            // A shift by a number.
            let amount = w >> 6 & 31;
            i.writes = if kind == 0 && amount == 0 { N | Z } else { N | Z | C };
            i.tells = Some(told);
            let loud = live & i.writes != 0;
            let (name, c) = (["LSL", "LSR", "ASR"][kind as usize], if loud { "_C" } else { "" });
            low(i, 0);
            i.push(if loud { " = LOGIC(" } else { " = " });
            match (kind, amount) {
                (0, 0) => low(i, 3),
                (0 | 1, 1..) if !loud => {
                    low(i, 3);
                    i.push(if kind == 0 { " << " } else { " >> " });
                    i.hex(amount, 2, puts::amount, 6);
                }
                (_, 0) => {
                    i.push(name).push("32").push(c).push("(");
                    low(i, 3);
                    i.push(")");
                }
                _ => {
                    i.push(name).push(c).push("(");
                    low(i, 3);
                    i.push(", ");
                    i.hex(amount, 2, puts::amount, 6);
                    i.push(")");
                }
            }
            i.push(if loud { ")" } else { "" });
        }
        3 => {
            // A sum or a difference of two, into a third.
            let less = bit(w, 9);
            i.writes = ALL;
            i.tells = Some(told);
            let loud = live & ALL != 0;
            low(i, 0);
            i.push(match (loud, less) {
                (true, true) => " = SUBS(",
                (true, false) => " = ADDS(",
                _ => " = ",
            });
            low(i, 3);
            i.push(match (loud, less) {
                (true, _) => ", ",
                (false, true) => " - ",
                (false, false) => " + ",
            });
            if bit(w, 10) {
                i.hex(w >> 6 & 7, 1, puts::three, 6);
            } else {
                low(i, 6);
            }
            i.push(if loud { ")" } else { "" });
        }
        4..8 => {
            // A register and a byte.
            let op = w >> 11 & 3;
            i.writes = if op == 0 { N | Z } else { ALL };
            let loud = live & i.writes != 0;
            if op != 1 {
                i.tells = Some(REGS[(w >> 8 & 7) as usize]);
            }
            let (before, between, after) = match (op, loud) {
                (0, false) => ("", " = ", ""),
                (0, true) => ("", " = LOGIC(", ")"),
                (1, _) => ("CMP(", ", ", ")"),
                (2, false) => ("", " += ", ""),
                (2, true) => ("ADDS_TO(", ", ", ")"),
                (_, false) => ("", " -= ", ""),
                (_, true) => ("SUBS_TO(", ", ", ")"),
            };
            i.push(before);
            low(i, 8);
            i.push(between);
            i.hex(eight, 2, puts::eight, 0);
            i.push(after);
        }
        8 if !bit(w, 10) => {
            // Two registers.
            let op = w >> 6 & 15;
            let (quiet, called, writes): (&str, &str, u16) = match op {
                0 => (" &= ", "ANDS_TO", N | Z),
                1 => (" ^= ", "EORS_TO", N | Z),
                2 => ("", "LSL", N | Z),
                3 => ("", "LSR", N | Z),
                4 => ("", "ASR", N | Z),
                5 => (" += ", "ADCS_TO", ALL),
                6 => (" -= ", "SBCS_TO", ALL),
                7 => ("", "ROR", N | Z),
                8 => ("", "TST", N | Z),
                9 => (" = -", "NEGS", ALL),
                10 => ("", "CMP", ALL),
                11 => ("", "CMN", ALL),
                12 => (" |= ", "ORRS_TO", N | Z),
                13 => (" *= ", "MULS_TO", N | Z),
                14 => (" &= ~", "BICS_TO", N | Z),
                _ => (" = ~", "LOGIC", N | Z),
            };
            i.writes = writes;
            let shift = matches!(op, 2 | 3 | 4 | 7);
            let loud = live & if shift { N | Z | C } else { writes } != 0;
            if matches!(op, 5 | 6) {
                i.reads |= C;
            }
            if !matches!(op, 8 | 10 | 11) {
                i.tells = Some(told);
            }
            match (op, loud) {
                (8 | 10 | 11, _) | (0 | 1 | 5 | 6 | 12 | 13 | 14, true) => {
                    i.push(called).push("(");
                    low(i, 0);
                    i.push(", ");
                    low(i, 3);
                    i.push(")");
                }
                (2 | 3 | 4 | 7, _) => {
                    i.push(called).push(if loud { "S_TO(" } else { "_TO(" });
                    low(i, 0);
                    i.push(", ");
                    low(i, 3);
                    i.push(")");
                }
                (9 | 15, true) => {
                    low(i, 0);
                    i.push(" = ").push(called).push(if op == 15 { "(~" } else { "(" });
                    low(i, 3);
                    i.push(")");
                }
                _ => {
                    low(i, 0);
                    i.push(quiet);
                    low(i, 3);
                    i.push(match op {
                        5 => " + C",
                        6 => " + !C",
                        _ => "",
                    });
                }
            }
        }
        8 => {
            // Two of all sixteen registers.
            let (d, s) = (w & 7 | w >> 4 & 8, w >> 3 & 15);
            let here = |i: &mut Insn| {
                i.push("HERE(");
                i.hex(at.wrapping_add(4), 8, puts::here4, 0);
                i.push(")");
            };
            let source = |i: &mut Insn| if s == 15 { here(i) } else { i.register("r", s, puts::reg, 3) };
            let target = |i: &mut Insn| i.register("r", d, puts::split, 0);
            match (w >> 8 & 3, d, s) {
                (3, _, 14) if w & 0x87 == 0 => {
                    i.flow = Flow::Back;
                    i.push("RETURN()");
                }
                (3, _, 15) if w & 0x87 == 0 => {
                    i.flow = Flow::Goto;
                    i.target = Some(at.wrapping_add(4) & !3);
                    i.target_mode = 0;
                    i.holes.push(Hole { put: puts::next_word, at: 0 });
                }
                (3, ..) if w & 0x87 == 0 => {
                    i.flow = Flow::Out;
                    i.push("BX(");
                    source(i);
                    i.push(")");
                }
                (3, ..) | (_, 15, 15) | (1, 15, _) | (1, _, 15) => return None,
                (0, 15, _) => {
                    i.flow = Flow::Out;
                    i.push("GO(");
                    here(i);
                    i.push(" + ");
                    source(i);
                    i.push(")");
                }
                (2, 15, 14) => {
                    i.flow = Flow::Back;
                    i.push("RETURN_THUMB()");
                }
                (2, 15, _) => {
                    i.flow = Flow::Out;
                    i.push("GO(");
                    source(i);
                    i.push(")");
                }
                (1, ..) => {
                    i.writes = ALL;
                    i.push("CMP(");
                    target(i);
                    i.push(", ");
                    source(i);
                    i.push(")");
                }
                (op, ..) => {
                    target(i);
                    i.push(if op == 0 { " += " } else { " = " });
                    source(i);
                }
            }
        }
        9 => {
            low(i, 8);
            i.push(" = M32(");
            i.hex((at.wrapping_add(4) & !3).wrapping_add(eight * 4), 8, puts::word8, 0);
            i.push(")");
        }
        10 | 11 => {
            // At the sum of two registers.
            let (name, load) = match w >> 9 & 7 {
                0 => ("SET32(", false),
                1 => ("SET16(", false),
                2 => ("SET8(", false),
                3 => ("MS8(", true),
                4 => ("M32(", true),
                5 => ("M16(", true),
                6 => ("M8(", true),
                _ => ("MS16(", true),
            };
            if load {
                low(i, 0);
                i.push(" = ");
            }
            i.push(name);
            low(i, 3);
            i.push(" + ");
            low(i, 6);
            if !load {
                i.push(", ");
                low(i, 0);
            }
            i.push(")");
        }
        12..18 => {
            // At a register and a number.
            let (load, away) = (bit(w, 11), w >> 6 & 31);
            let (size, away) = match w >> 12 {
                6 => ("32(", away * 4),
                7 => ("8(", away),
                _ => ("16(", away * 2),
            };
            if load {
                low(i, 0);
                i.push(" = M").push(size);
            } else {
                i.push("SET").push(size);
            }
            low(i, 3);
            if away != 0 {
                i.push(" + ");
                i.hex(
                    away,
                    2,
                    match w >> 12 {
                        6 => puts::some_scaled::<5, 4>,
                        7 => puts::some_scaled::<5, 1>,
                        _ => puts::some_scaled::<5, 2>,
                    },
                    6,
                );
            }
            if !load {
                i.push(", ");
                low(i, 0);
            }
            i.push(")");
        }
        18 | 19 => {
            // On the stack.
            if bit(w, 11) {
                low(i, 8);
                i.push(" = M32(sp + ");
                i.hex(eight * 4, 3, puts::scaled::<8, 4>, 0);
            } else {
                i.push("SET32(sp + ");
                i.hex(eight * 4, 3, puts::scaled::<8, 4>, 0);
                i.push(", ");
                low(i, 8);
            }
            i.push(")");
        }
        20 => {
            low(i, 8);
            i.push(" = ");
            i.hex((at.wrapping_add(4) & !3).wrapping_add(eight * 4), 8, puts::word8, 0);
        }
        21 => {
            low(i, 8);
            i.push(" = sp + ");
            i.hex(eight * 4, 3, puts::scaled::<8, 4>, 0);
        }
        22 | 23 => match w >> 8 & 15 {
            0 => {
                i.push(if bit(w, 7) { "sp -= " } else { "sp += " });
                i.hex((w & 0x7f) * 4, 3, puts::scaled::<7, 4>, 0);
            }
            which @ (4 | 5 | 12 | 13) => {
                i.push(match which {
                    4 => "PUSH(",
                    5 => "PUSH_LR(",
                    12 => "POP(",
                    _ => "POP_PC(",
                });
                i.hex(eight, 2, puts::eight, 0);
                i.push(")");
                if which == 13 {
                    i.flow = Flow::Back;
                }
            }
            _ => return None,
        },
        24 | 25 => {
            i.push(if bit(w, 11) { "LDMIA_W(" } else { "STMIA_W(" });
            low(i, 8);
            i.push(", ");
            i.hex(eight, 2, puts::eight, 0);
            i.push(")");
        }
        26 | 27 => match w >> 8 & 15 {
            15 => {
                i.push("SWI(");
                i.hex(eight, 2, puts::eight, 0);
                i.push(")");
            }
            14 => return None,
            cond => {
                let (text, reads) = CONDS[cond as usize];
                i.cond = Some(text.to_owned());
                i.reads |= reads;
                i.flow = Flow::Goto;
                i.target = Some(at.wrapping_add(4).wrapping_add((i32::from(eight as u8 as i8) * 2) as u32));
                i.holes.push(Hole { put: puts::hop8, at: 0 });
            }
        },
        28 => {
            i.flow = Flow::Goto;
            i.target = Some(at.wrapping_add(4).wrapping_add(((w << 21) as i32 >> 20) as u32));
            i.holes.push(Hole { put: puts::hop11, at: 0 });
        }
        30 => {
            // A call is this and the instruction after it.
            let high = at.wrapping_add(4).wrapping_add(((w << 21) as i32 >> 9) as u32);
            let next = bytes.get(2..4).map(get).filter(|next| next >> 11 == 31);
            if let Some(next) = next {
                i.len = 4;
                i.flow = Flow::Call;
                i.target = Some(high.wrapping_add((next & 0x7ff) << 1));
                i.holes.push(Hole { put: puts::call22, at: 0 });
            } else {
                i.push("SET_LR(");
                i.hex(high, 8, puts::high22, 0);
                i.push(")");
            }
        }
        31 => {
            i.flow = Flow::Call;
            i.odd = true;
            i.push("CALL_LR(");
            i.hex((w & 0x7ff) << 1, 3, puts::scaled::<11, 2>, 0);
            i.push(")");
        }
        _ => return None,
    }
    Some(insn)
}

pub struct Arm;

pub fn table() -> &'static Table {
    static TABLE: LazyLock<Table> = LazyLock::new(|| Table::new(&Arm));
    &TABLE
}

/// The instructions of ARM with their numbers nothing: each way to say something once.
fn shapes_arm() -> Vec<u32> {
    let always = 0xe000_0000u32;
    let mut out = Vec::new();
    let mut later = Vec::new();
    for op in 0..16u32 {
        for s in 0..2u32 {
            for rd in [0, 15] {
                for rn in [0, 15] {
                    let (test, one) = ((8..12).contains(&op), matches!(op, 13 | 15));
                    if test && (s == 0 || rd == 15) || one && rn == 15 {
                        continue;
                    }
                    let head = always | op << 21 | s << 20 | rn << 16 | rd << 12;
                    // An address by the instruction's own is said as a number is, and a number comes first.
                    let near = s == 0 && rn == 15 && rd == 0 && matches!(op, 2 | 4);
                    if near { &mut later } else { &mut out }.push(head | 1 << 25);
                    for rm in [0, 15] {
                        for kind in 0..4 {
                            out.extend([head | kind << 5 | rm, head | 1 << 7 | kind << 5 | rm, head | kind << 5 | 1 << 4 | rm]);
                        }
                    }
                }
            }
        }
    }
    out.extend([0xe1a0_f00e, 0xe1b0_f00e, 0xe25e_f000, 0xe12f_ff10, 0xe12f_ff1e]);
    for bits in 0..4 {
        out.push(0xe000_0090 | bits << 20);
    }
    for bits in 0..8 {
        out.push(0xe080_0090 | bits << 20);
    }
    out.extend([0xe100_0090, 0xe140_0090, 0xe10f_0000, 0xe14f_0000, 0xe120_f000, 0xe160_f000, 0xe320_f000, 0xe360_f000]);
    for bits in 0..32 {
        // A number that is added to a register and is not kept there is not written if it is
        // nothing, and one by the instruction's own address is said as an address.
        let plain = bits & 0x1a == 0x18;
        let numbers = |head: u32, rn: u32| match (plain, rn) {
            (true, 15) => vec![head],
            (false, 15) => vec![],
            (true, _) => vec![head, head | 1],
            (false, _) => vec![head],
        };
        for rn in [0, 15] {
            for rd in [0, 15] {
                let head = 0xe400_0000 | bits << 20 | rn << 16 | rd << 12;
                out.extend(numbers(head, rn));
                for kind in 0..4 {
                    out.extend([head | 1 << 25 | kind << 5, head | 1 << 25 | 1 << 7 | kind << 5]);
                }
            }
            for kind in 1..4 {
                let head = 0xe000_0090 | bits << 20 | rn << 16 | kind << 5;
                if bits & 4 == 0 {
                    out.push(head);
                } else {
                    out.extend(numbers(head, rn));
                }
            }
        }
        out.push(0xe800_0000 | bits << 20);
    }
    out.extend([0xea00_0000, 0xeb00_0000, 0xef00_0000]);
    // A branch under each condition, though any instruction can be under one.
    out.extend((0..14).map(|cond| 0x0a00_0000 | cond << 28));
    // Added before taken off, for the address that is neither.
    out.extend(later.into_iter().rev());
    out
}

fn shapes_thumb() -> Vec<Vec<u8>> {
    let mut out: Vec<u32> = Vec::new();
    for kind in 0..3 {
        out.extend([kind << 11, kind << 11 | 1 << 6]);
    }
    out.extend((0..4).map(|bits| 0x1800 | bits << 9));
    out.extend((0..4).map(|op| 0x2000 | op << 11));
    out.extend((0..16).map(|op| 0x4000 | op << 6));
    for op in 0..3 {
        for d in [0, 15] {
            for s in [0, 14, 15] {
                out.push(0x4400 | op << 8 | (d >> 3) << 7 | s << 3 | d & 7);
            }
        }
    }
    out.extend([0x4700, 0x4770, 0x4778, 0x4800]);
    out.extend((0..8).map(|bits| 0x5000 | bits << 9));
    for bits in 0..4 {
        out.extend([0x6000 | bits << 11, 0x6000 | bits << 11 | 1 << 6]);
    }
    for bits in 0..2 {
        out.extend([0x8000 | bits << 11, 0x8000 | bits << 11 | 1 << 6]);
    }
    out.extend([0x9000, 0x9800, 0xa000, 0xa800, 0xb000, 0xb080, 0xb400, 0xb500, 0xbc00, 0xbd00, 0xc000, 0xc800]);
    out.extend((0..14).map(|cond| 0xd000 | cond << 8));
    out.extend([0xdf00, 0xe000, 0xf000, 0xf800]);
    let mut out: Vec<Vec<u8>> = out.into_iter().map(|w| (w as u16).to_le_bytes().to_vec()).collect();
    out.push(vec![0x00, 0xf0, 0x00, 0xf8]);
    out
}

type Conds = &'static [(&'static str, &'static str)];

impl Isa for Arm {
    fn name(&self) -> &'static str {
        "arm"
    }

    fn header(&self) -> &'static str {
        include_str!("code/arm.h")
    }

    fn read(&self, bytes: &[u8], at: u32, mode: u8, live: u16) -> Option<Insn> {
        if mode & THUMB != 0 { read_thumb(bytes, at, live) } else { read_arm(bytes, at, live) }
    }

    fn shapes(&self) -> Vec<(Vec<u8>, u8)> {
        let arm = shapes_arm().into_iter().map(|w| (w.to_le_bytes().to_vec(), 0));
        let all = arm.chain(shapes_thumb().into_iter().map(|bytes| (bytes, THUMB)));
        // The registers of each are the first, as far as they are numbers of it.
        all.filter(|(bytes, mode)| {
            self.read(bytes, 0x1000, *mode, 0).is_some_and(|insn| {
                let text = format!("{} {}", insn.cond.as_deref().unwrap_or_default(), insn.text);
                key(&["r"], &text).1.iter().all(|(value, digits)| *digits != 0 || *value == 0)
            })
        })
        .collect()
    }

    fn flags(&self) -> u16 {
        ALL
    }

    fn zero_sign(&self) -> u16 {
        N | Z
    }

    fn registers(&self) -> &'static [&'static str] {
        &["r"]
    }

    fn tellers(&self) -> &'static [&'static str] {
        &REGS[..15]
    }

    fn told(&self) -> &'static [(&'static str, &'static str)] {
        &[("Z", "R == 0"), ("!Z", "R != 0"), ("N", "SIGNED(R) < 0"), ("!N", "SIGNED(R) >= 0")]
    }

    fn test(&self, register: &str) -> Option<String> {
        Some(format!("CMP({register}, 0x00)"))
    }

    fn compares(&self) -> &'static [(&'static str, Conds)] {
        static ALL: [(&str, Conds); 1] = [(
            "CMP",
            &[
                ("Z", "=="),
                ("!Z", "!="),
                ("C", ">="),
                ("!C", "<"),
                ("C && !Z", ">"),
                ("!C || Z", "<="),
                ("N == V", "SIGNED>="),
                ("N != V", "SIGNED<"),
                ("!Z && N == V", "SIGNED>"),
                ("Z || N != V", "SIGNED<="),
            ],
        )];
        &ALL
    }

    fn contraries(&self) -> &'static [(&'static str, &'static str)] {
        &[("C && !Z", "!C || Z"), ("N == V", "N != V"), ("!Z && N == V", "Z || N != V")]
    }

    fn nop(&self) -> &'static [u8] {
        &[0x00, 0x00, 0xa0, 0xe1]
    }

    fn nop_in(&self, set: &str) -> &'static [u8] {
        if set == "THUMB" { &[0xc0, 0x46] } else { self.nop() }
    }

    fn align(&self) -> u32 {
        4
    }

    fn set(&self, mode: u8) -> &'static str {
        if mode & THUMB != 0 { "THUMB" } else { "ARM" }
    }

    fn sets(&self) -> &'static [&'static str] {
        &["ARM", "THUMB"]
    }

    fn under(&self, set: &str, cond: &str, bytes: &mut [u8]) -> bool {
        let Some(number) = CONDS.iter().position(|(text, _)| *text == cond).filter(|_| set == "ARM" && bytes.len() >= 4) else {
            return false;
        };
        bytes[3] = bytes[3] & 0x0f | (number as u8) << 4;
        true
    }
}

/// What the processor is wired to. An address is a whole number of what is read or written there.
pub trait Bus {
    fn read(&mut self, at: u32, size: u8) -> u32;
    fn write(&mut self, at: u32, size: u8, value: u32);

    /// An instruction.
    fn fetch(&mut self, at: u32, size: u8) -> u32 {
        self.read(at, size)
    }

    /// How many clocks an access at an address takes.
    fn clocks(&mut self, _at: u32, _size: u8) -> u32 {
        1
    }

    /// Whether something asks for an interrupt.
    fn asked(&mut self) -> bool {
        false
    }

    /// Whether something would ask for one if it were let: that much wakes a processor that waits.
    fn pending(&mut self) -> bool {
        self.asked()
    }

    /// A call of the system, for a machine that answers it itself: `false` has the processor go
    /// to the system's program.
    fn call(&mut self, _core: &mut Core, _number: u8) -> bool {
        false
    }
}

/// The modes that have registers of their own: both that have none, then the fast interrupt, the
/// interrupt, the system's, and the two for what went wrong.
fn bank(mode: u32) -> usize {
    match mode & 31 {
        0x11 => 1,
        0x12 => 2,
        0x13 => 3,
        0x17 => 4,
        0x1b => 5,
        _ => 0,
    }
}

const STATE: u32 = 0x20;
const NO_IRQ: u32 = 0x80;

#[derive(Debug, Clone)]
pub struct Core {
    /// The last is the address of the instruction that runs next.
    pub r: [u32; 16],
    pub cpsr: u32,
    /// The stack, the way back and the saved status of each mode.
    banks: [[u32; 3]; 6],
    /// The five more registers of the fast interrupt, and those of all other modes.
    fast: [u32; 5],
    usual: [u32; 5],
    /// Until something asks for an interrupt.
    pub halted: bool,
    spent: u32,
}

impl Default for Core {
    fn default() -> Self {
        Self { r: [0; 16], cpsr: 0xd3, banks: [[0; 3]; 6], fast: [0; 5], usual: [0; 5], halted: false, spent: 0 }
    }
}

impl Core {
    pub fn thumb(&self) -> bool {
        self.cpsr & STATE != 0
    }

    fn c(&self) -> bool {
        bit(self.cpsr, 29)
    }

    fn set_nz(&mut self, value: u32) {
        self.cpsr = self.cpsr & 0x3fff_ffff | value & 0x8000_0000 | u32::from(value == 0) << 30;
    }

    fn set_c(&mut self, carry: bool) {
        self.cpsr = self.cpsr & !(1 << 29) | u32::from(carry) << 29;
    }

    fn holds(&self, cond: u32) -> bool {
        let (n, z, c, v) = (bit(self.cpsr, 31), bit(self.cpsr, 30), bit(self.cpsr, 29), bit(self.cpsr, 28));
        match cond {
            0 => z,
            1 => !z,
            2 => c,
            3 => !c,
            4 => n,
            5 => !n,
            6 => v,
            7 => !v,
            8 => c && !z,
            9 => !c || z,
            10 => n == v,
            11 => n != v,
            12 => !z && n == v,
            13 => z || n != v,
            _ => true,
        }
    }

    /// The registers of another mode come in, and those of this one are kept.
    pub fn set_mode(&mut self, mode: u32) {
        let (old, new) = (bank(self.cpsr), bank(mode));
        if old != new {
            self.banks[old][..2].copy_from_slice(&self.r[13..15]);
            self.r[13..15].copy_from_slice(&self.banks[new][..2]);
            if old == 1 {
                self.fast.copy_from_slice(&self.r[8..13]);
                self.r[8..13].copy_from_slice(&self.usual);
            }
            if new == 1 {
                self.usual.copy_from_slice(&self.r[8..13]);
                self.r[8..13].copy_from_slice(&self.fast);
            }
        }
        self.cpsr = self.cpsr & !31 | mode & 31;
    }

    pub fn set_cpsr(&mut self, value: u32) {
        self.set_mode(value);
        self.cpsr = value;
    }

    /// The stack of a mode that is not the one it is in.
    pub fn set_stack(&mut self, mode: u32, value: u32) {
        if bank(mode) == bank(self.cpsr) {
            self.r[13] = value;
        } else {
            self.banks[bank(mode)][0] = value;
        }
    }

    fn spsr(&self) -> u32 {
        match bank(self.cpsr) {
            0 => self.cpsr,
            mode => self.banks[mode][2],
        }
    }

    /// Goes to one of the processor's own places, in the mode that is for it.
    fn enter(&mut self, mode: u32, vector: u32, back: u32) {
        let before = self.cpsr;
        self.set_mode(mode);
        self.banks[bank(mode)][2] = before;
        self.r[14] = back;
        self.cpsr = self.cpsr & !STATE | NO_IRQ;
        self.r[15] = vector;
    }

    /// Goes to an address whose lowest bit says which instruction set is there.
    fn exchange(&mut self, to: u32) {
        if to & 1 != 0 {
            self.cpsr |= STATE;
            self.r[15] = to & !1;
        } else {
            self.cpsr &= !STATE;
            self.r[15] = to & !3;
        }
    }

    fn reg(&self, n: u32, pc: u32) -> u32 {
        if n == 15 { pc } else { self.r[n as usize] }
    }

    fn add(&mut self, a: u32, b: u32, carry: bool, flags: bool) -> u32 {
        let wide = u64::from(a) + u64::from(b) + u64::from(carry);
        let sum = wide as u32;
        if flags {
            self.set_nz(sum);
            self.set_c(wide >> 32 != 0);
            self.cpsr = self.cpsr & !(1 << 28) | (!(a ^ b) & (a ^ sum)) >> 31 << 28;
        }
        sum
    }

    /// A shift and the carry it leaves. One by a number has its own meaning for no places.
    fn shift(&self, kind: u32, v: u32, by: u32, number: bool) -> (u32, bool) {
        let c = self.c();
        match (kind, by) {
            (0, 0) => (v, c),
            (0, 1..32) => (v << by, bit(v, 32 - by)),
            (0, 32) => (0, bit(v, 0)),
            (0, _) => (0, false),
            (1, 0) if !number => (v, c),
            (1, 0 | 32) => (0, bit(v, 31)),
            (1, 1..32) => (v >> by, bit(v, by - 1)),
            (1, _) => (0, false),
            (2, 0) if !number => (v, c),
            (2, 1..32) => ((v as i32 >> by) as u32, bit(v, by - 1)),
            (2, _) => ((v as i32 >> 31) as u32, bit(v, 31)),
            (_, 0) if number => (u32::from(c) << 31 | v >> 1, bit(v, 0)),
            (_, 0) => (v, c),
            _ if by & 31 == 0 => (v, bit(v, 31)),
            _ => (v.rotate_right(by & 31), bit(v, (by & 31) - 1)),
        }
    }

    fn load(&mut self, bus: &mut impl Bus, at: u32, size: u8) -> u32 {
        self.spent += bus.clocks(at, size);
        bus.read(at, size)
    }

    fn store(&mut self, bus: &mut impl Bus, at: u32, size: u8, value: u32) {
        self.spent += bus.clocks(at, size);
        bus.write(at, size, value);
    }

    /// A word, turned if its address is not a whole number of words.
    fn load_word(&mut self, bus: &mut impl Bus, at: u32) -> u32 {
        self.load(bus, at & !3, 4).rotate_right((at & 3) * 8)
    }

    fn load_half(&mut self, bus: &mut impl Bus, at: u32) -> u32 {
        self.load(bus, at & !1, 2).rotate_right((at & 1) * 8)
    }

    fn load_signed_half(&mut self, bus: &mut impl Bus, at: u32) -> u32 {
        if at & 1 != 0 { self.load(bus, at, 1) as u8 as i8 as u32 } else { self.load(bus, at, 2) as u16 as i16 as u32 }
    }

    /// One instruction, or the start of an interrupt. Gives the clocks it took.
    pub fn step(&mut self, bus: &mut impl Bus) -> u32 {
        self.spent = 0;
        if self.halted && bus.pending() {
            self.halted = false;
        }
        if self.cpsr & NO_IRQ == 0 && bus.asked() {
            self.halted = false;
            self.enter(0x12, 0x18, self.r[15].wrapping_add(4));
            return 3;
        }
        if self.halted {
            return 1;
        }
        let at = self.r[15];
        if self.thumb() {
            let at = at & !1;
            self.spent += bus.clocks(at, 2);
            let w = bus.fetch(at, 2);
            self.r[15] = at.wrapping_add(2);
            self.run_thumb(bus, w, at);
        } else {
            let at = at & !3;
            self.spent += bus.clocks(at, 4);
            let w = bus.fetch(at, 4);
            self.r[15] = at.wrapping_add(4);
            if self.holds(w >> 28) {
                self.run_arm(bus, w, at);
            }
        }
        self.spent.max(1)
    }

    fn system(&mut self, bus: &mut impl Bus, number: u8) {
        if !bus.call(self, number) {
            self.enter(0x13, 8, self.r[15]);
        }
    }

    fn unknown(&mut self) {
        self.enter(0x1b, 4, self.r[15]);
    }

    fn run_arm(&mut self, bus: &mut impl Bus, w: u32, at: u32) {
        let (rn, rd, rs, rm) = ((w >> 16 & 15) as usize, (w >> 12 & 15) as usize, (w >> 8 & 15) as usize, (w & 15) as usize);
        match w >> 25 & 7 {
            0 | 1 if w & 0x0fff_fff0 == 0x012f_ff10 => {
                self.spent += 2;
                self.exchange(self.reg(w & 15, at.wrapping_add(8)));
            }
            0 if w & 0x0fc0_00f0 == 0x90 => {
                let mut product = self.r[rm].wrapping_mul(self.r[rs]);
                if bit(w, 21) {
                    product = product.wrapping_add(self.r[rd]);
                }
                self.r[rn] = product;
                if bit(w, 20) {
                    self.set_nz(product);
                }
                self.spent += 2;
            }
            0 if w & 0x0f80_00f0 == 0x0080_0090 => {
                let (a, b) = (self.r[rm], self.r[rs]);
                let mut product = if bit(w, 22) { (i64::from(a as i32) * i64::from(b as i32)) as u64 } else { u64::from(a) * u64::from(b) };
                if bit(w, 21) {
                    product = product.wrapping_add(u64::from(self.r[rn]) << 32 | u64::from(self.r[rd]));
                }
                self.r[rd] = product as u32;
                self.r[rn] = (product >> 32) as u32;
                if bit(w, 20) {
                    self.cpsr = self.cpsr & 0x3fff_ffff | ((product >> 63) as u32) << 31 | u32::from(product == 0) << 30;
                }
                self.spent += 3;
            }
            0 if w & 0x0fb0_0ff0 == 0x0100_0090 => {
                let (address, value) = (self.r[rn], self.r[rm]);
                self.r[rd] = if bit(w, 22) {
                    let was = self.load(bus, address, 1);
                    self.store(bus, address, 1, value & 0xff);
                    was
                } else {
                    let was = self.load_word(bus, address);
                    self.store(bus, address & !3, 4, value);
                    was
                };
            }
            0 if w & 0x90 == 0x90 => {
                let offset = if bit(w, 22) { w >> 4 & 0xf0 | w & 15 } else { self.r[rm] };
                let address = self.address(w, at, offset);
                match (bit(w, 20), w >> 5 & 3) {
                    (true, 1) => self.r[rd] = self.load_half(bus, address),
                    (true, 2) => self.r[rd] = self.load(bus, address, 1) as u8 as i8 as u32,
                    (true, 3) => self.r[rd] = self.load_signed_half(bus, address),
                    (false, 1) => self.store(bus, address & !1, 2, self.r[rd] & 0xffff),
                    _ => self.unknown(),
                }
            }
            0 if w & 0x0fbf_0fff == 0x010f_0000 => self.r[rd] = if bit(w, 22) { self.spsr() } else { self.cpsr },
            0 | 1 if w & 0x0db0_f000 == 0x0120_f000 => {
                let value = if bit(w, 25) { (w & 0xff).rotate_right((w >> 8 & 15) * 2) } else { self.r[rm] };
                let mut mask = (0..4).filter(|n| bit(w, 16 + n)).fold(0, |mask, n| mask | 0xffu32 << (n * 8));
                // A program that is no part of the system changes its flags alone.
                if self.cpsr & 31 == 0x10 {
                    mask &= 0xff00_0000;
                }
                if bit(w, 22) {
                    let mode = bank(self.cpsr);
                    if mode != 0 {
                        self.banks[mode][2] = self.banks[mode][2] & !mask | value & mask;
                    }
                } else {
                    // Which instruction set it is in is not changed this way.
                    let mask = mask & !STATE;
                    self.set_cpsr(self.cpsr & !mask | value & mask);
                }
            }
            0 | 1 => self.data(w, at),
            3 if bit(w, 4) => self.unknown(),
            2 | 3 => {
                let offset =
                    if bit(w, 25) { self.shift(w >> 5 & 3, self.reg(w & 15, at.wrapping_add(8)), w >> 7 & 31, true).0 } else { w & 0xfff };
                let address = self.address(w, at, offset);
                match (bit(w, 20), bit(w, 22)) {
                    (true, byte) => {
                        let value = if byte { self.load(bus, address, 1) } else { self.load_word(bus, address) };
                        if rd == 15 {
                            self.r[15] = value & !3;
                            self.spent += 2;
                        } else {
                            self.r[rd] = value;
                        }
                        self.spent += 1;
                    }
                    (false, true) => self.store(bus, address, 1, self.reg(w >> 12 & 15, at.wrapping_add(12)) & 0xff),
                    (false, false) => self.store(bus, address & !3, 4, self.reg(w >> 12 & 15, at.wrapping_add(12))),
                }
            }
            4 => self.transfer(bus, rn, w & 0xffff, [bit(w, 24), bit(w, 23), bit(w, 22), bit(w, 21), bit(w, 20)], at),
            5 => {
                if bit(w, 24) {
                    self.r[14] = at.wrapping_add(4);
                }
                self.r[15] = at.wrapping_add(8).wrapping_add(((w << 8) as i32 >> 6) as u32);
                self.spent += 2;
            }
            7 if bit(w, 24) => self.system(bus, (w >> 16) as u8),
            _ => self.unknown(),
        }
    }

    /// The address of a load or a store, with what it does to its register.
    fn address(&mut self, w: u32, at: u32, offset: u32) -> u32 {
        let rn = w >> 16 & 15;
        let base = self.reg(rn, at.wrapping_add(8));
        let moved = if bit(w, 23) { base.wrapping_add(offset) } else { base.wrapping_sub(offset) };
        let before = bit(w, 24);
        if (!before || bit(w, 21)) && rn != 15 {
            self.r[rn as usize] = moved;
        }
        if before { moved } else { base }
    }

    fn data(&mut self, w: u32, at: u32) {
        let (op, s, rd) = (w >> 21 & 15, bit(w, 20), (w >> 12 & 15) as usize);
        let pc = at.wrapping_add(8);
        let (b, carry) = if bit(w, 25) {
            let turn = (w >> 8 & 15) * 2;
            let value = (w & 0xff).rotate_right(turn);
            (value, if turn == 0 { self.c() } else { bit(value, 31) })
        } else if bit(w, 4) {
            self.spent += 1;
            self.shift(w >> 5 & 3, self.reg(w & 15, pc.wrapping_add(4)), self.reg(w >> 8 & 15, pc.wrapping_add(4)) & 0xff, false)
        } else {
            self.shift(w >> 5 & 3, self.reg(w & 15, pc), w >> 7 & 31, true)
        };
        let a = self.reg(w >> 16 & 15, pc);
        let test = (8..12).contains(&op);
        let flags = s && (rd != 15 || test);
        let c = self.c();
        let result = match op {
            2 | 10 => self.add(a, !b, true, flags),
            3 => self.add(b, !a, true, flags),
            4 | 11 => self.add(a, b, false, flags),
            5 => self.add(a, b, c, flags),
            6 => self.add(a, !b, c, flags),
            7 => self.add(b, !a, c, flags),
            _ => {
                let value = match op {
                    0 | 8 => a & b,
                    1 | 9 => a ^ b,
                    12 => a | b,
                    13 => b,
                    14 => a & !b,
                    _ => !b,
                };
                if flags {
                    self.set_nz(value);
                    self.set_c(carry);
                }
                value
            }
        };
        if test {
            return;
        }
        if rd == 15 {
            if s {
                self.set_cpsr(self.spsr());
            }
            self.r[15] = result & if self.thumb() { !1 } else { !3 };
            self.spent += 2;
        } else {
            self.r[rd] = result;
        }
    }

    /// The registers of a list to the memory or from it. `how` is whether the address moves
    /// before each, whether it goes up, whether the registers are the user's, whether the
    /// register keeps where it got to, and whether they are loaded.
    fn transfer(&mut self, bus: &mut impl Bus, rn: usize, list: u32, how: [bool; 5], at: u32) {
        let [before, up, other, keeps, load] = how;
        let base = self.r[rn];
        // With no register at all it is the program counter, and sixteen words are gone by.
        let (list, bytes) = if list == 0 { (0x8000, 0x40) } else { (list, list.count_ones() * 4) };
        let low = if up { base } else { base.wrapping_sub(bytes) };
        let mut address = (if before == up { low.wrapping_add(4) } else { low }) & !3;
        let after = if up { base.wrapping_add(bytes) } else { base.wrapping_sub(bytes) };
        let mode = self.cpsr & 31;
        let user = other && !(load && bit(list, 15));
        if user {
            self.set_mode(0x1f);
        }
        if keeps && load {
            self.r[rn] = after;
        }
        let first = list.trailing_zeros() as usize;
        for n in (0..16).filter(|n| bit(list, *n as u32)) {
            if load {
                let value = self.load(bus, address, 4);
                if n == 15 {
                    if other {
                        self.set_cpsr(self.spsr());
                    }
                    self.r[15] = value & if self.thumb() { !1 } else { !3 };
                    self.spent += 2;
                } else {
                    self.r[n] = value;
                }
            } else {
                let value = match n {
                    15 => at.wrapping_add(12),
                    _ if n == rn && n != first && keeps => after,
                    _ => self.r[n],
                };
                self.store(bus, address, 4, value);
            }
            address = address.wrapping_add(4);
        }
        if user {
            self.set_mode(mode);
        }
        if keeps && !load {
            self.r[rn] = after;
        }
    }

    fn run_thumb(&mut self, bus: &mut impl Bus, w: u32, at: u32) {
        let low = |n: u32| (w >> n & 7) as usize;
        let eight = w & 0xff;
        let pc = at.wrapping_add(4);
        match w >> 11 {
            kind @ 0..3 => {
                let (value, carry) = self.shift(kind, self.r[low(3)], w >> 6 & 31, true);
                self.r[low(0)] = value;
                self.set_nz(value);
                self.set_c(carry);
            }
            3 => {
                let (a, b) = (self.r[low(3)], if bit(w, 10) { w >> 6 & 7 } else { self.r[low(6)] });
                self.r[low(0)] = if bit(w, 9) { self.add(a, !b, true, true) } else { self.add(a, b, false, true) };
            }
            4..8 => {
                let d = low(8);
                match w >> 11 & 3 {
                    0 => {
                        self.r[d] = eight;
                        self.set_nz(eight);
                    }
                    1 => _ = self.add(self.r[d], !eight, true, true),
                    2 => self.r[d] = self.add(self.r[d], eight, false, true),
                    _ => self.r[d] = self.add(self.r[d], !eight, true, true),
                }
            }
            8 if !bit(w, 10) => {
                let (d, a, b, c) = (low(0), self.r[low(0)], self.r[low(3)], self.c());
                let logic = |core: &mut Self, value: u32| {
                    core.set_nz(value);
                    core.r[d] = value;
                };
                match w >> 6 & 15 {
                    0 => logic(self, a & b),
                    1 => logic(self, a ^ b),
                    op @ (2 | 3 | 4 | 7) => {
                        let (value, carry) = self.shift([0, 1, 2, 0, 0, 3][op as usize - 2], a, b & 0xff, false);
                        logic(self, value);
                        self.set_c(carry);
                        self.spent += 1;
                    }
                    5 => self.r[d] = self.add(a, b, c, true),
                    6 => self.r[d] = self.add(a, !b, c, true),
                    8 => self.set_nz(a & b),
                    9 => self.r[d] = self.add(0, !b, true, true),
                    10 => _ = self.add(a, !b, true, true),
                    11 => _ = self.add(a, b, false, true),
                    12 => logic(self, a | b),
                    13 => {
                        logic(self, a.wrapping_mul(b));
                        self.spent += 2;
                    }
                    14 => logic(self, a & !b),
                    _ => logic(self, !b),
                }
            }
            8 => {
                let d = w & 7 | w >> 4 & 8;
                let b = self.reg(w >> 3 & 15, pc);
                match w >> 8 & 3 {
                    0 | 2 => {
                        let value = if bit(w, 9) { b } else { self.reg(d, pc).wrapping_add(b) };
                        if d == 15 {
                            self.r[15] = value & !1;
                            self.spent += 2;
                        } else {
                            self.r[d as usize] = value;
                        }
                    }
                    1 => _ = self.add(self.reg(d, pc), !b, true, true),
                    _ if w & 0x87 != 0 => self.unknown(),
                    _ => {
                        self.exchange(b);
                        self.spent += 2;
                    }
                }
            }
            9 => self.r[low(8)] = self.load(bus, (pc & !3).wrapping_add(eight * 4), 4),
            10 | 11 => {
                let address = self.r[low(3)].wrapping_add(self.r[low(6)]);
                let d = low(0);
                match w >> 9 & 7 {
                    0 => self.store(bus, address & !3, 4, self.r[d]),
                    1 => self.store(bus, address & !1, 2, self.r[d] & 0xffff),
                    2 => self.store(bus, address, 1, self.r[d] & 0xff),
                    3 => self.r[d] = self.load(bus, address, 1) as u8 as i8 as u32,
                    4 => self.r[d] = self.load_word(bus, address),
                    5 => self.r[d] = self.load_half(bus, address),
                    6 => self.r[d] = self.load(bus, address, 1),
                    _ => self.r[d] = self.load_signed_half(bus, address),
                }
            }
            12..18 => {
                let (d, away) = (low(0), w >> 6 & 31);
                let base = self.r[low(3)];
                match (w >> 12, bit(w, 11)) {
                    (6, true) => self.r[d] = self.load_word(bus, base.wrapping_add(away * 4)),
                    (6, false) => self.store(bus, base.wrapping_add(away * 4) & !3, 4, self.r[d]),
                    (7, true) => self.r[d] = self.load(bus, base.wrapping_add(away), 1),
                    (7, false) => self.store(bus, base.wrapping_add(away), 1, self.r[d] & 0xff),
                    (_, true) => self.r[d] = self.load_half(bus, base.wrapping_add(away * 2)),
                    (_, false) => self.store(bus, base.wrapping_add(away * 2) & !1, 2, self.r[d] & 0xffff),
                }
            }
            18 => self.store(bus, self.r[13].wrapping_add(eight * 4) & !3, 4, self.r[low(8)]),
            19 => self.r[low(8)] = self.load_word(bus, self.r[13].wrapping_add(eight * 4)),
            20 => self.r[low(8)] = (pc & !3).wrapping_add(eight * 4),
            21 => self.r[low(8)] = self.r[13].wrapping_add(eight * 4),
            22 | 23 => match w >> 8 & 15 {
                0 if bit(w, 7) => self.r[13] = self.r[13].wrapping_sub((w & 0x7f) * 4),
                0 => self.r[13] = self.r[13].wrapping_add((w & 0x7f) * 4),
                4 | 5 => self.transfer(bus, 13, eight | (w & 0x100) << 6, [true, false, false, true, false], at),
                12 | 13 => self.transfer(bus, 13, eight | (w & 0x100) << 7, [false, true, false, true, true], at),
                _ => self.unknown(),
            },
            24 | 25 => self.transfer(bus, low(8), eight, [false, true, false, true, bit(w, 11)], at),
            26 | 27 => match w >> 8 & 15 {
                15 => self.system(bus, eight as u8),
                14 => self.unknown(),
                cond => {
                    if self.holds(cond) {
                        self.r[15] = pc.wrapping_add((i32::from(eight as u8 as i8) * 2) as u32);
                        self.spent += 2;
                    }
                }
            },
            28 => {
                self.r[15] = pc.wrapping_add(((w << 21) as i32 >> 20) as u32);
                self.spent += 2;
            }
            30 => self.r[14] = pc.wrapping_add(((w << 21) as i32 >> 9) as u32),
            31 => {
                let to = self.r[14].wrapping_add((w & 0x7ff) << 1);
                self.r[14] = at.wrapping_add(2) | 1;
                self.r[15] = to & !1;
                self.spent += 2;
            }
            _ => self.unknown(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm(word: u32, at: u32, live: u16) -> Insn {
        Arm.read(&word.to_le_bytes(), at, 0, live).unwrap()
    }

    fn thumb(word: u16, at: u32, live: u16) -> Insn {
        Arm.read(&word.to_le_bytes(), at, THUMB, live).unwrap()
    }

    #[test]
    fn the_statements_say_what_the_instructions_do() {
        assert_eq!(arm(0xe081_0102, 0x100, 0).text, "r0 = r1 + (r2 << 0x02)");
        assert_eq!(arm(0xe091_0102, 0x100, ALL).text, "r0 = ADDS(r1, (r2 << 0x02))");
        assert_eq!(arm(0xe3a0_0301, 0x100, 0).text, "r0 = 0x04000000");
        assert_eq!(arm(0xe59f_1010, 0x100, 0).text, "r1 = M32(0x00000118)");
        assert_eq!(arm(0xe28f_0008, 0x100, 0).text, "r0 = 0x00000110");
        assert_eq!(arm(0xe5b1_2004, 0x100, 0).text, "r2 = M32((r1 += 0x004))");
        assert_eq!(arm(0xe4c1_2001, 0x100, 0).text, "SET8(POST_ADD(r1, 0x001), r2)");
        assert_eq!(arm(0xe1d1_20b2, 0x100, 0).text, "r2 = M16(r1 + 0x02)");
        assert_eq!(arm(0xe92d_4010, 0x100, 0).text, "STMDB_W(r13, 0x4010)");
        assert_eq!(arm(0xe1b0_00a1, 0x100, ALL).text, "r0 = LOGIC(LSR_C(r1, 0x01))");
        let back = arm(0xe8bd_8010, 0x100, 0);
        assert_eq!((back.text.as_str(), back.flow), ("LDMIA_W(r13, 0x8010)", Flow::Back));
        let under = arm(0x1a00_0002, 0x100, 0);
        assert_eq!((under.cond.as_deref(), under.flow, under.target), (Some("!Z"), Flow::Goto, Some(0x110)));
        assert_eq!(thumb(0x1c08, 0x100, 0).text, "r0 = r1 + 0x0");
        assert_eq!(thumb(0x4902, 0x102, 0).text, "r1 = M32(0x0000010c)");
        assert_eq!(thumb(0x9102, 0x100, 0).text, "SET32(sp + 0x008, r1)");
        assert_eq!(thumb(0x3801, 0x100, ALL).text, "SUBS_TO(r0, 0x01)");
        assert_eq!(thumb(0x3801, 0x100, 0).text, "r0 -= 0x01");
        assert_eq!(thumb(0x4640, 0x100, 0).text, "r0 = r8");
        let call = Arm.read(&[0x00, 0xf0, 0x02, 0xf8], 0x100, THUMB, 0).unwrap();
        assert_eq!((call.len, call.flow, call.target), (4, Flow::Call, Some(0x108)));
    }

    #[test]
    fn every_instruction_reads_back() {
        let table = table();
        let shapes = Arm.shapes();
        assert!(shapes.len() > 2000, "{}", shapes.len());
        for (bytes, mode) in shapes {
            let set = Arm.set(mode);
            for live in Arm.lives() {
                let Some(insn) = Arm.read(&bytes, 0x4000, mode, *live) else { continue };
                let made = table.make(set, insn.flow, insn.cond.as_deref(), &insn.text, insn.target, 0x4000);
                assert!(made.iter().any(|m| m.bytes == bytes[..insn.len]), "{bytes:02x?} {insn:?} {made:?}");
            }
        }
    }

    #[test]
    fn any_instruction_of_arm_is_under_a_condition() {
        let table = table();
        let insn = arm(0x1081_0102, 0x4000, 0);
        assert_eq!(insn.cond.as_deref(), Some("!Z"));
        let made = table.make("ARM", insn.flow, insn.cond.as_deref(), &insn.text, None, 0x4000);
        assert_eq!(made[0].bytes, 0x1081_0102u32.to_le_bytes());
        assert!(table.has("ARM", Flow::Goto, Some("N != V"), "") && !table.has("ARM", Flow::Goto, Some("r0 == 0"), ""));
        assert_eq!(table.make("THUMB", Flow::On, Some("Z"), "r0 = r1 + 0x0", None, 0x4000).len(), 0);
    }

    struct Memory(Vec<u8>);

    impl Bus for Memory {
        fn read(&mut self, at: u32, size: u8) -> u32 {
            let at = at as usize;
            (0..usize::from(size)).fold(0, |value, n| value | u32::from(self.0[at + n]) << (n * 8))
        }

        fn write(&mut self, at: u32, size: u8, value: u32) {
            (0..usize::from(size)).for_each(|n| self.0[at as usize + n] = (value >> (n * 8)) as u8);
        }
    }

    #[test]
    fn a_program_of_both_sets_runs() {
        // r0 = 5; r1 = the address after, with its lowest bit; BX(r1); then in THUMB r0 += 3 and back.
        let words: [u32; 4] = [0xe3a0_0005, 0xe28f_1001, 0xe12f_ff11, 0x4770_3003];
        let mut memory = Memory(words.iter().flat_map(|w| w.to_le_bytes()).chain([0; 16]).collect());
        let mut core = Core { cpsr: 0x1f, ..Core::default() };
        core.r[14] = 0x20;
        (0..5).for_each(|_| _ = core.step(&mut memory));
        assert_eq!((core.r[0], core.r[15], core.thumb()), (8, 0x20, false));
    }

    #[test]
    fn an_interrupt_has_its_own_stack_and_comes_back() {
        struct Asks(Memory, bool);
        impl Bus for Asks {
            fn read(&mut self, at: u32, size: u8) -> u32 {
                self.0.read(at, size)
            }
            fn write(&mut self, at: u32, size: u8, value: u32) {
                self.0.write(at, size, value);
            }
            fn asked(&mut self) -> bool {
                std::mem::take(&mut self.1)
            }
        }
        let mut memory = vec![0; 0x40];
        // At the interrupt's place: back to where it came from.
        memory[0x18..0x1c].copy_from_slice(&0xe25e_f004u32.to_le_bytes());
        memory[0x20..0x24].copy_from_slice(&0xe1a0_0000u32.to_le_bytes());
        let mut bus = Asks(Memory(memory), true);
        let mut core = Core { cpsr: 0x1f, ..Core::default() };
        core.set_stack(0x12, 0x3000);
        (core.r[13], core.r[15]) = (0x2000, 0x20);
        core.step(&mut bus);
        assert_eq!((core.r[13], core.r[14], core.r[15], core.cpsr & 0xff), (0x3000, 0x24, 0x18, 0x92));
        core.step(&mut bus);
        assert_eq!((core.r[13], core.r[15], core.cpsr & 0xff), (0x2000, 0x20, 0x1f));
    }
}
