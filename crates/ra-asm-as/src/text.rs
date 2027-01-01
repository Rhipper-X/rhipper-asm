//! The pieces of an instruction's text: its mnemonic, its operands, and the numbers and symbols
//! an operand is made of.

/// A value an operand names: a number, or a symbol and what is added to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Expr {
    Num(i64),
    Sym { name: String, addend: i64 },
}

/// The mnemonic and the rest of the line, split at the first white space.
pub(crate) fn mnemonic(text: &str) -> (&str, &str) {
    let text = text.trim();
    match text.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, rest.trim()),
        None => (text, ""),
    }
}

/// The operands of a line: split at the commas outside parentheses, each trimmed.
pub(crate) fn operands(text: &str) -> Vec<&str> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (mut depth, mut start) = (0u32, 0);
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out
}

/// A number: decimal or `0x` hex, with a sign before it. A hex number of 64 bits is its bits.
pub(crate) fn number(text: &str) -> Option<i64> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits = digits.trim_start();
    let value = if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()?
    } else if digits.starts_with(|c: char| c.is_ascii_digit()) {
        digits.parse::<u64>().ok()?
    } else {
        return None;
    };
    Some(if negative { (value as i64).wrapping_neg() } else { value as i64 })
}

/// Whether `text` is a name a label or a symbol may have.
pub(crate) fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '.')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$')
}

/// A number, a symbol, or a symbol with a number added or taken away. The number may be a sum.
pub(crate) fn expr(text: &str) -> Option<Expr> {
    let Sum { number, mut plus, minus } = sum(text)?;
    match (plus.pop(), plus.is_empty() && minus.is_empty()) {
        (None, true) => Some(Expr::Num(number)),
        (Some(name), true) => Some(Expr::Sym { name, addend: number }),
        _ => None,
    }
}

/// What an expression comes to: a number, with the addresses of some symbols added to it and
/// those of others taken away.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Sum {
    pub(crate) number: i64,
    pub(crate) plus: Vec<String>,
    pub(crate) minus: Vec<String>,
}

/// Reads an expression: numbers and names with `+` and `-`, before them `|`, `^` and `&`, and
/// before those `*`, `/`, `%`, `<<` and `>>`, as the usual assembler has them; the unary `-` and
/// `~`, and parentheses. Only `+` and `-` take names.
pub(crate) fn sum(text: &str) -> Option<Sum> {
    let mut reader = SumReader { rest: text.trim(), depth: 0 };
    let sum = reader.sum()?;
    reader.rest.is_empty().then_some(sum)
}

struct SumReader<'a> {
    rest: &'a str,
    depth: u32,
}

impl SumReader<'_> {
    /// Takes one of `signs` if the text goes on with it.
    fn sign(&mut self, signs: &[&'static str]) -> Option<&'static str> {
        let sign = signs.iter().find(|sign| self.rest.starts_with(**sign))?;
        self.rest = self.rest[sign.len()..].trim_start();
        Some(sign)
    }

    fn sum(&mut self) -> Option<Sum> {
        let mut all = self.bits()?;
        while let Some(sign) = self.sign(&["+", "-"]) {
            let mut next = self.bits()?;
            if sign == "-" {
                next = negated(next);
            }
            all.number = all.number.wrapping_add(next.number);
            all.plus.append(&mut next.plus);
            all.minus.append(&mut next.minus);
        }
        Some(all)
    }

    fn bits(&mut self) -> Option<Sum> {
        let mut left = self.product()?;
        while let Some(sign) = self.sign(&["|", "^", "&"]) {
            let (a, b) = (plain(&left)?, plain(&self.product()?)?);
            left.number = match sign {
                "|" => a | b,
                "^" => a ^ b,
                _ => a & b,
            };
        }
        Some(left)
    }

    fn product(&mut self) -> Option<Sum> {
        let mut left = self.one()?;
        while let Some(sign) = self.sign(&["*", "/", "%", "<<", ">>"]) {
            let (a, b) = (plain(&left)?, plain(&self.one()?)?);
            left.number = match sign {
                "*" => a.wrapping_mul(b),
                "/" => a.checked_div(b)?,
                "%" => a.checked_rem(b)?,
                "<<" => a.checked_shl(u32::try_from(b).ok()?)?,
                _ => ((a as u64).checked_shr(u32::try_from(b).ok()?)?) as i64,
            };
        }
        Some(left)
    }

    fn one(&mut self) -> Option<Sum> {
        // Deeper than any text a person or a compiler writes: a made one must not use up the stack.
        if self.depth > 64 {
            return None;
        }
        self.depth += 1;
        let found = match self.sign(&["(", "-", "+", "~"]) {
            Some("(") => {
                let inner = self.sum()?;
                self.sign(&[")"])?;
                inner
            }
            Some("-") => negated(self.one()?),
            Some("+") => self.one()?,
            Some(_) => Sum { number: !plain(&self.one()?)?, ..Sum::default() },
            None => {
                let end = self.rest.find(|c| !in_word(c)).unwrap_or(self.rest.len());
                let (word, rest) = self.rest.split_at(end);
                self.rest = rest.trim_start();
                match number(word) {
                    Some(number) => Sum { number, ..Sum::default() },
                    None if is_name(word) => Sum { plus: vec![word.to_owned()], ..Sum::default() },
                    None => return None,
                }
            }
        };
        self.depth -= 1;
        Some(found)
    }
}

/// The number of a sum that names no symbol.
fn plain(sum: &Sum) -> Option<i64> {
    (sum.plus.is_empty() && sum.minus.is_empty()).then_some(sum.number)
}

fn negated(sum: Sum) -> Sum {
    Sum { number: sum.number.wrapping_neg(), plus: sum.minus, minus: sum.plus }
}

/// Whether a name or a number may have `c` in it.
pub(crate) fn in_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_line() {
        assert_eq!(mnemonic("lw\t$2, 0x10($sp)"), ("lw", "$2, 0x10($sp)"));
        assert_eq!(mnemonic(" nop "), ("nop", ""));
        assert_eq!(operands("r0,@(4,r1)"), ["r0", "@(4,r1)"]);
        assert_eq!(operands("$2, 0x10($sp)"), ["$2", "0x10($sp)"]);
        assert_eq!(operands(""), [] as [&str; 0]);
    }

    #[test]
    fn reads_numbers_and_symbols() {
        assert_eq!(number("0x10"), Some(16));
        assert_eq!(number("-0x8000"), Some(-0x8000));
        assert_eq!(number("-12"), Some(-12));
        assert_eq!(number("0xffffffff80000400"), Some(0xffff_ffff_8000_0400_u64 as i64));
        assert_eq!(number("x10"), None);
        assert_eq!(expr("loop"), Some(Expr::Sym { name: "loop".to_owned(), addend: 0 }));
        assert_eq!(expr(".L1 + 8"), Some(Expr::Sym { name: ".L1".to_owned(), addend: 8 }));
        assert_eq!(expr("table-4"), Some(Expr::Sym { name: "table".to_owned(), addend: -4 }));
        assert_eq!(expr("@r1"), None);
    }

    #[test]
    fn reads_sums() {
        let value = |text: &str| sum(text).filter(|sum| sum.plus.is_empty() && sum.minus.is_empty()).map(|sum| sum.number);
        assert_eq!(value("1 + 2*3"), Some(7));
        assert_eq!(value("(1+2)*3 - -4"), Some(13));
        assert_eq!(value("1<<4|3"), Some(19));
        assert_eq!(value("~0xff & 0x1f0"), Some(0x100));
        assert_eq!(value("7/2 + 7%2"), Some(4));
        assert_eq!(value("1/0"), None);
        assert_eq!(value("1 2"), None);
        assert_eq!(value("(1"), None);
        assert_eq!(value(&"(".repeat(10_000)), None);
        let names = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect::<Vec<_>>();
        assert_eq!(sum("end-(start+4)"), Some(Sum { number: -4, plus: names(&["end"]), minus: names(&["start"]) }));
        assert_eq!(expr("end-start"), None);
        assert_eq!(expr("table+4*3"), Some(Expr::Sym { name: "table".to_owned(), addend: 12 }));
        assert_eq!(sum("2*name"), None);
    }
}
