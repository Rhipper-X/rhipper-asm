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

/// A number, a symbol, or a symbol with a number added or taken away.
pub(crate) fn expr(text: &str) -> Option<Expr> {
    let text = text.trim();
    if let Some(value) = number(text) {
        return Some(Expr::Num(value));
    }
    let split = text.char_indices().skip(1).find(|&(_, c)| c == '+' || c == '-').map_or(text.len(), |(at, _)| at);
    let (name, rest) = (text[..split].trim(), &text[split..]);
    if !is_name(name) {
        return None;
    }
    let addend = if rest.is_empty() { 0 } else { number(rest)? };
    Some(Expr::Sym { name: name.to_owned(), addend })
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
}
