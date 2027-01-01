//! What a processor says of its instructions so that they can be written as C and read back.
//!
//! A processor has one function for both ways, [`Isa::read`]: it decodes an instruction and gives
//! the statement that says what it does. [`Table`] runs that function over every encoding the
//! processor has, and keeps the statements by their text with the numbers left out: that is the way
//! back, so whatever the one direction prints the other one reads.

use std::collections::HashMap;

/// Writes a number into an instruction: the number, the instruction's bytes, where the field is,
/// and the address of the instruction. `false` where the number does not fit.
pub type Put = fn(u32, &mut [u8], usize, u32) -> bool;

/// A number of a statement, which is a field of its instruction.
#[derive(Debug, Clone, Copy)]
pub struct Hole {
    pub put: Put,
    pub at: usize,
}

/// Where an instruction goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Flow {
    /// To the next one.
    #[default]
    On,
    /// To `target`, for good.
    Goto,
    /// To `target`, and back to the next one.
    Call,
    /// Back to the caller.
    Back,
    /// To where only the run knows.
    Out,
}

/// An instruction and the statement that says it.
#[derive(Debug, Clone, Default)]
pub struct Insn {
    pub len: usize,
    pub flow: Flow,
    /// Where it goes, for a `Goto` or a `Call` to a known address.
    pub target: Option<u32>,
    /// The condition it is under, in C.
    pub cond: Option<String>,
    /// The statement without its semicolon. A `Goto` or a `Call` with a target has none; its hole
    /// is the target's.
    pub text: String,
    pub holes: Vec<Hole>,
    /// The flags it reads and those it writes, in the processor's own bits.
    pub reads: u16,
    pub writes: u16,
    /// The register that the zero and sign flags tell of afterwards.
    pub tells: Option<&'static str>,
    /// How the processor decodes from here on (register widths, the instruction set).
    pub mode: u8,
    /// How it decodes at `target`.
    pub target_mode: u8,
    /// No program has it on purpose: where nothing ran it, what looks like it is data.
    pub odd: bool,
}

impl Insn {
    /// Adds a number as C, `digits` hexadecimal ones, that is the field `at` of the instruction.
    pub fn hex(&mut self, value: u32, digits: usize, put: Put, at: usize) {
        use std::fmt::Write;
        let _ = write!(self.text, "0x{value:0digits$x}");
        self.holes.push(Hole { put, at });
    }

    /// Adds a register whose number is a field.
    pub fn register(&mut self, name: &str, number: u32, put: Put, at: usize) {
        use std::fmt::Write;
        let _ = write!(self.text, "{name}{number}");
        self.holes.push(Hole { put, at });
    }

    pub fn push(&mut self, text: &str) -> &mut Self {
        self.text.push_str(text);
        self
    }
}

/// A processor.
pub trait Isa: Sync {
    /// The name its C header has.
    fn name(&self) -> &'static str;

    /// The header: the registers and what the statements call.
    fn header(&self) -> &'static str;

    /// The instruction at `bytes`, which is at the address `at`; its statement works out those of
    /// its flags that are in `live`. `None` for what is no instruction.
    fn read(&self, bytes: &[u8], at: u32, mode: u8, live: u16) -> Option<Insn>;

    /// Every encoding with its numbers zero, with the mode it is decoded in; where two say the same,
    /// the one an assembler would take comes first.
    fn shapes(&self) -> Vec<(Vec<u8>, u8)>;

    /// The sets of live flags that make a difference to the statements.
    fn lives(&self) -> &'static [u16] {
        &[0, 0xffff]
    }

    /// Every flag there is.
    fn flags(&self) -> u16;

    /// The flags that are the zero and the sign of [`Insn::tells`].
    fn zero_sign(&self) -> u16;

    /// The registers of [`Insn::tells`].
    fn tellers(&self) -> &'static [&'static str] {
        &[]
    }

    /// The conditions of the zero and sign flags as conditions on a register `R`, for a register
    /// an instruction just told of: `("Z", "R == 0")`.
    fn told(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// The statement that has the flags tell of a register, for a condition that nothing before it
    /// has worked out.
    fn test(&self, _register: &str) -> Option<String> {
        None
    }

    /// What its registers are called before their number, where the number is a field of the
    /// instruction like any other: `D` of `D3`.
    fn registers(&self) -> &'static [&'static str] {
        &[]
    }

    /// The functions that compare, as `CMP`, with what each condition is of the two operands:
    /// `("Z", "==")`, or `("LT", "S16<")` where both are in an `S16()`. One that has a single
    /// operand compares it with 0.
    fn compares(&self) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
        &[]
    }

    /// Conditions that are each other's contrary and are no `!` apart.
    fn contraries(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// An instruction that does nothing.
    fn nop(&self) -> &'static [u8];

    /// The unit of its instructions' addresses.
    fn align(&self) -> u32 {
        1
    }

    /// The instruction set of a mode, for a processor with several: a macro before the functions
    /// that are in it. Statements are looked up in the set of their function.
    fn set(&self, _mode: u8) -> &'static str {
        ""
    }

    /// The sets there are.
    fn sets(&self) -> &'static [&'static str] {
        &[""]
    }

    /// The instruction that does nothing in a set.
    fn nop_in(&self, _set: &str) -> &'static [u8] {
        self.nop()
    }

    /// Puts an instruction of a set under a condition, where the condition is a field that every
    /// instruction has: such a processor's [`Isa::shapes`] need not have each one under each.
    fn under(&self, _set: &str, _cond: &str, _bytes: &mut [u8]) -> bool {
        false
    }
}

/// The contrary of a condition.
pub fn contrary(isa: &dyn Isa, cond: &str) -> String {
    for (one, other) in isa.contraries() {
        if *one == cond {
            return (*other).to_owned();
        }
        if *other == cond {
            return (*one).to_owned();
        }
    }
    if let Some((left, operator, right)) = compare(cond) {
        let other = match operator {
            "==" => "!=",
            "!=" => "==",
            "<" => ">=",
            ">=" => "<",
            ">" => "<=",
            _ => ">",
        };
        return format!("{left} {other} {right}");
    }
    if let Some(inner) = cond.strip_prefix('!') {
        if let Some(whole) = inner.strip_prefix('(').and_then(|i| i.strip_suffix(')')).filter(|_| closes_at_end(inner)) {
            return whole.to_owned();
        }
        return inner.to_owned();
    }
    let simple = cond.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || (cond.ends_with(')') && !cond.contains(' ') && !cond.starts_with('('));
    if simple { format!("!{cond}") } else { format!("!({cond})") }
}

/// Whether the parenthesis `text` starts with closes at its end.
fn closes_at_end(text: &str) -> bool {
    let mut depth = 0;
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1 == text.len();
                }
            }
            _ => {}
        }
    }
    false
}

/// The two sides of a comparison and its operator, where the text is one comparison and nothing
/// around it.
pub fn compare(text: &str) -> Option<(&str, &str, &str)> {
    let bytes = text.as_bytes();
    let (mut depth, mut found) = (0, None);
    let mut i = 0;
    while i < bytes.len() {
        let two = text.get(i..i + 2).unwrap_or_default();
        let mut step = 1;
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            _ if depth > 0 => {}
            _ if matches!(two, "&&" | "||") => return None,
            _ if matches!(two, "<<" | ">>" | "->") => step = 2,
            _ if matches!(two, "==" | "!=" | "<=" | ">=") => {
                step = 2;
                if found.replace((i, 2)).is_some() {
                    return None;
                }
            }
            b'<' | b'>' if found.replace((i, 1)).is_some() => {
                return None;
            }
            _ => {}
        }
        i += step;
    }
    found.map(|(i, n)| (text[..i].trim(), &text[i..i + n], text[i + n..].trim()))
}

/// The key of a statement in a [`Table`], and the numbers that are its holes: hexadecimal ones are
/// left out of the key but for how many digits they have, and so is the space between words. The
/// number of one of the `registers` is one of them, with no digits.
pub fn key(registers: &[&str], text: &str) -> (String, Vec<(u32, usize)>) {
    let bytes = text.as_bytes();
    let (mut out, mut numbers) = (String::with_capacity(text.len()), Vec::new());
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            let between =
                out.bytes().last().is_some_and(word) && bytes[i..].iter().find(|b| !b.is_ascii_whitespace()).copied().is_some_and(word);
            if between && !out.ends_with(' ') {
                out.push(' ');
            }
            i += 1;
        } else if word(b) {
            let end = bytes[i..].iter().position(|b| !word(*b)).map_or(bytes.len(), |n| i + n);
            let token = &text[i..end];
            let digits = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X"));
            if let Some((value, digits)) = digits.and_then(|d| u32::from_str_radix(d, 16).ok().map(|v| (v, d.len()))) {
                numbers.push((value, digits));
                out.push('#');
                out.push(char::from_digit(digits as u32, 16).unwrap_or('8'));
            } else {
                // The part of a register that is meant may follow its number: `D3w`.
                let register = registers.iter().find_map(|name| {
                    let rest = token.strip_prefix(name)?;
                    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                    let (number, part) = rest.split_at(end);
                    let plain = (number.len() == 1 || !number.starts_with('0')) && part.bytes().all(|b| b.is_ascii_lowercase());
                    Some((*name, number.parse().ok().filter(|_| plain)?, part))
                });
                match register {
                    Some((name, number, part)) => {
                        numbers.push((number, 0));
                        out.push_str(name);
                        out.push('%');
                        out.push_str(part);
                    }
                    None => out.push_str(token),
                }
            }
            i = end;
        } else {
            out.push(b as char);
            i += 1;
        }
    }
    (out, numbers)
}

/// One encoding of a statement.
#[derive(Debug, Clone)]
struct Shape {
    base: Vec<u8>,
    mode: u8,
    holes: Vec<Hole>,
    tells: Option<&'static str>,
    writes: u16,
}

/// The statements of a processor, by their text.
pub struct Table {
    pub isa: &'static dyn Isa,
    shapes: HashMap<String, Vec<Shape>>,
}

/// An instruction made of a statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub bytes: Vec<u8>,
    /// Which of the statement's encodings it is.
    pub which: usize,
    pub tells: Option<&'static str>,
    pub writes: u16,
}

/// What a statement does with the program's flow, as the start of its key.
fn prefix(registers: &[&str], set: &str, flow: Flow, cond: Option<&str>) -> String {
    let verb = match flow {
        Flow::On | Flow::Back | Flow::Out => "",
        Flow::Goto => "goto",
        Flow::Call => "call",
    };
    match cond {
        Some(cond) => format!("{set}if({}){verb}:", key(registers, cond).0),
        None => format!("{set}{verb}:"),
    }
}

impl Table {
    pub fn new(isa: &'static dyn Isa) -> Self {
        let mut shapes: HashMap<String, Vec<Shape>> = HashMap::new();
        for (base, mode) in isa.shapes() {
            for live in isa.lives() {
                let Some(insn) = isa.read(&base, 0x1000, mode, *live) else { continue };
                // Without a target the statement is all there is of a jump: `text` says it.
                let flow = if insn.target.is_some() { insn.flow } else { Flow::On };
                let names = isa.registers();
                let start = prefix(names, isa.set(mode), flow, insn.cond.as_deref());
                let all = shapes.entry(start + &key(names, &insn.text).0).or_default();
                let base = base[..insn.len].to_vec();
                if !all.iter().any(|s| s.base == base) {
                    all.push(Shape { base, mode, holes: insn.holes, tells: insn.tells, writes: insn.writes });
                }
            }
        }
        Self { isa, shapes }
    }

    /// The encodings of a statement at the address `at`, the best first; `target` is where a jump
    /// or a call goes.
    pub fn make(&self, set: &str, flow: Flow, cond: Option<&str>, text: &str, target: Option<u32>, at: u32) -> Vec<Made> {
        let made = self.make_as_is(set, flow, cond, text, target, at);
        match cond {
            // The condition may be a field of the instruction that has none.
            Some(cond) if made.is_empty() => {
                let mut made = self.make_as_is(set, flow, None, text, target, at);
                made.retain_mut(|m| self.isa.under(set, cond, &mut m.bytes));
                made
            }
            _ => made,
        }
    }

    fn make_as_is(&self, set: &str, flow: Flow, cond: Option<&str>, text: &str, target: Option<u32>, at: u32) -> Vec<Made> {
        let start = prefix(self.isa.registers(), set, if target.is_some() { flow } else { Flow::On }, cond);
        let (name, numbers) = self.key(text);
        let of_cond = cond.map(|c| self.key(c).1).unwrap_or_default();
        let made = self.with(&(start.clone() + &name), &of_cond, &numbers, target, at).filter(|m| !m.is_empty() || target.is_some());
        made.unwrap_or_else(|| {
            // Numbers with fewer digits than the instruction has, or decimal ones.
            widen(text)
                .iter()
                .find_map(|wider| {
                    let (name, numbers) = self.key(wider);
                    self.with(&(start.clone() + &name), &of_cond, &numbers, target, at).filter(|m| !m.is_empty())
                })
                .unwrap_or_default()
        })
    }

    pub fn key(&self, text: &str) -> (String, Vec<(u32, usize)>) {
        key(self.isa.registers(), text)
    }

    fn with(&self, name: &str, of_cond: &[(u32, usize)], numbers: &[(u32, usize)], target: Option<u32>, at: u32) -> Option<Vec<Made>> {
        let made = |which: usize, shape: &Shape| {
            let mut bytes = shape.base.clone();
            let values = of_cond.iter().chain(numbers).map(|(v, _)| *v).chain(target);
            let mut holes = shape.holes.iter();
            for value in values {
                let hole = holes.next()?;
                if !(hole.put)(value, &mut bytes, hole.at, at) {
                    return None;
                }
            }
            // Which register it tells of may be one of the numbers.
            let tells = match shape.tells {
                Some(_) if !self.isa.registers().is_empty() => self.isa.read(&bytes, at, shape.mode, 0).and_then(|i| i.tells),
                tells => tells,
            };
            holes.next().is_none().then_some(Made { bytes, which, tells, writes: shape.writes })
        };
        self.shapes.get(name).map(|all| all.iter().enumerate().filter_map(|(i, s)| made(i, s)).collect())
    }

    /// The register whose value the flags are of after a statement, wherever the statement is: an
    /// address that would not fit from some place does not change it.
    pub fn tells(&self, set: &str, text: &str) -> Option<&'static str> {
        let (name, numbers) = self.key(text);
        let shape = self.shapes.get(&(prefix(self.isa.registers(), set, Flow::On, None) + &name))?.first()?;
        shape.tells?;
        if self.isa.registers().is_empty() {
            return shape.tells;
        }
        let mut bytes = shape.base.clone();
        for (hole, (value, _)) in shape.holes.iter().zip(&numbers) {
            (hole.put)(*value, &mut bytes, hole.at, 0x1000);
        }
        self.isa.read(&bytes, 0x1000, shape.mode, 0)?.tells
    }

    /// Whether there is an instruction for such a jump, call or return under the condition.
    pub fn has(&self, set: &str, flow: Flow, cond: Option<&str>, text: &str) -> bool {
        let has = |cond: Option<&str>| self.shapes.contains_key(&(prefix(self.isa.registers(), set, flow, cond) + &self.key(text).0));
        has(cond) || cond.is_some_and(|c| self.isa.under(set, c, &mut [0; 8]) && has(None))
    }

    /// The statements that begin as `text` does, for a message about one there is no instruction for.
    pub fn like(&self, set: &str, text: &str) -> Vec<String> {
        let (name, _) = self.key(text);
        let start: String = name.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let mut out: Vec<String> = self
            .shapes
            .keys()
            .filter_map(|k| k.strip_prefix(set)?.strip_prefix(':'))
            .filter(|k| !start.is_empty() && k.starts_with(&start))
            .map(str::to_owned)
            .collect();
        out.sort_by_key(|k| (k.len().abs_diff(name.len()), k.clone()));
        out.truncate(4);
        out
    }
}

/// The ways to write the numbers of `text` with more digits, or its decimal numbers as hexadecimal
/// ones.
fn widen(text: &str) -> Vec<String> {
    // The places of the numbers.
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut places = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if word(bytes[i]) {
            let end = bytes[i..].iter().position(|b| !word(*b)).map_or(bytes.len(), |n| i + n);
            let token = &text[i..end];
            let value = match token.strip_prefix("0x") {
                Some(digits) => u32::from_str_radix(digits, 16).ok(),
                None => token.parse().ok(),
            };
            if let Some(value) = value {
                places.push((i, end, value));
            }
            i = end;
        } else {
            i += 1;
        }
    }
    if places.len() > 4 {
        return Vec::new();
    }
    let mut out = vec![text.to_owned()];
    // From the last to the first, so that the places before stay where they are.
    for (start, end, value) in places.into_iter().rev() {
        let least = format!("{value:x}").len();
        out = out
            .iter()
            .flat_map(|t| {
                let as_is = std::iter::once(t.clone());
                let wider = [2, 4, 6, 8].into_iter().filter(|w| *w >= least).map(|w| format!("{}0x{value:0w$x}{}", &t[..start], &t[end..]));
                as_is.chain(wider).collect::<Vec<_>>()
            })
            .collect();
    }
    out
}

/// The fields most processors have.
pub mod put {
    pub fn u8(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bytes[at] = value as u8;
        value < 0x100
    }

    pub fn le16(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bytes[at..at + 2].copy_from_slice(&(value as u16).to_le_bytes());
        value < 0x1_0000
    }

    pub fn le24(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bytes[at..at + 3].copy_from_slice(&value.to_le_bytes()[..3]);
        value < 0x100_0000
    }

    pub fn be16(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bytes[at..at + 2].copy_from_slice(&(value as u16).to_be_bytes());
        value < 0x1_0000
    }

    pub fn be32(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
        true
    }

    pub fn le32(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        true
    }

    /// An address as a signed pair of bytes, the high one first, from where they are.
    pub fn be_rel16(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(at as u32)) as i32;
        be16(away as u32 & 0xffff, bytes, at, here);
        i16::try_from(away).is_ok()
    }

    /// The amount a signed byte takes away.
    pub fn minus(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bytes[at] = value.wrapping_neg() as u8;
        (1..=0x80).contains(&value)
    }

    /// The amount a signed byte adds.
    pub fn plus(value: u32, bytes: &mut [u8], at: usize, _: u32) -> bool {
        bytes[at] = value as u8;
        value < 0x80
    }

    /// An address as a signed byte from the end of the instruction, which the byte is the end of.
    pub fn rel8(value: u32, bytes: &mut [u8], at: usize, here: u32) -> bool {
        let away = value.wrapping_sub(here.wrapping_add(at as u32 + 1)) as u16 as i16;
        bytes[at] = away as u8;
        i8::try_from(away).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_leaves_the_numbers_out() {
        assert_eq!(key(&[], "A = U8(0x0012 + X)"), ("A=U8(#4+X)".to_owned(), vec![(0x12, 4)]));
        assert_eq!(key(&[], "push  A").0, "push A");
        assert_eq!(key(&[], "R1 = 12").0, "R1=12");
        assert_eq!(key(&["R"], "R1w = R12 + RX + R01"), ("R%w=R%+RX+R01".to_owned(), vec![(1, 0), (12, 0)]));
    }

    #[test]
    fn numbers_widen() {
        assert!(widen("A = 5").contains(&"A = 0x05".to_owned()));
        assert!(widen("U8(0x3) = 0x1ff").contains(&"U8(0x03) = 0x01ff".to_owned()));
    }
}
