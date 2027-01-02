//! The tokens of LLVM's textual IR.

use crate::Error;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    /// `%name` or `%12`.
    Local(String),
    /// `@name`.
    Global(String),
    /// `!name` or `!12`.
    Meta(String),
    /// `#12`: a group of attributes.
    Group,
    Ident(String),
    /// `name:` at the start of a block.
    Label(String),
    Int(i128),
    /// `0x...`: the bits of a double.
    Hex(u64),
    Fp(f64),
    Str(Vec<u8>),
    /// `c"..."`.
    CStr(Vec<u8>),
    Punct(char),
    Ellipsis,
    Eof,
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'$' | b'-')
}

/// A quoted string from the byte after its opening quote: its bytes, with `\xx` read as the
/// byte of those two hex digits, and where the text goes on.
fn quoted(bytes: &[u8], mut at: usize, line: u32) -> Result<(Vec<u8>, usize), Error> {
    let mut out = Vec::new();
    loop {
        match bytes.get(at) {
            None | Some(b'\n') => return Err(Error::at(line, "a string with no end")),
            Some(b'"') => return Ok((out, at + 1)),
            Some(b'\\') => {
                if bytes.get(at + 1) == Some(&b'\\') {
                    out.push(b'\\');
                    at += 2;
                } else {
                    let digits = bytes.get(at + 1..at + 3).and_then(|d| std::str::from_utf8(d).ok());
                    let byte = digits.and_then(|d| u8::from_str_radix(d, 16).ok());
                    out.push(byte.ok_or_else(|| Error::at(line, "a string escape that is not two hex digits"))?);
                    at += 3;
                }
            }
            Some(&byte) => {
                out.push(byte);
                at += 1;
            }
        }
    }
}

/// A name after `%`, `@` or `!`: quoted, or of the characters a name may have.
fn name(bytes: &[u8], at: usize, line: u32) -> Result<(String, usize), Error> {
    if bytes.get(at) == Some(&b'"') {
        let (text, end) = quoted(bytes, at + 1, line)?;
        return Ok((String::from_utf8_lossy(&text).into_owned(), end));
    }
    let end = at + bytes[at..].iter().take_while(|&&c| is_ident(c)).count();
    Ok((String::from_utf8_lossy(&bytes[at..end]).into_owned(), end))
}

/// The tokens of a source, each with its line. The lines that define metadata and the debug
/// records inside a function say nothing about the program and are left out.
pub(crate) fn lex(source: &str) -> Result<Vec<(Tok, u32)>, Error> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let (mut at, mut line) = (0, 1u32);
    let mut line_start = true;
    while at < bytes.len() {
        let c = bytes[at];
        if c == b'\n' {
            line += 1;
            at += 1;
            line_start = true;
            continue;
        }
        if c.is_ascii_whitespace() {
            at += 1;
            continue;
        }
        let skip_line = c == b';' || (line_start && (c == b'!' || bytes[at..].starts_with(b"#dbg_")));
        if skip_line {
            at += bytes[at..].iter().take_while(|&&c| c != b'\n').count();
            continue;
        }
        // The printer's words beside a number, as `/* (nan inf) */`.
        if bytes[at..].starts_with(b"/*") {
            let Some(length) = source[at + 2..].find("*/") else { return Err(Error::at(line, "a comment with no end")) };
            let end = at + 2 + length + 2;
            line += bytes[at..end].iter().filter(|&&c| c == b'\n').count() as u32;
            at = end;
            continue;
        }
        line_start = false;
        match c {
            b'%' | b'@' | b'!' if bytes.get(at + 1).is_some_and(|&c| is_ident(c) || c == b'"') => {
                let (text, end) = name(bytes, at + 1, line)?;
                out.push((
                    match c {
                        b'%' => Tok::Local(text),
                        b'@' => Tok::Global(text),
                        _ => Tok::Meta(text),
                    },
                    line,
                ));
                at = end;
            }
            b'!' => {
                out.push((Tok::Meta(String::new()), line));
                at += 1;
            }
            b'#' => {
                at += 1 + bytes[at + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
                out.push((Tok::Group, line));
            }
            b'"' => {
                let (text, end) = quoted(bytes, at + 1, line)?;
                at = end;
                if bytes.get(at) == Some(&b':') {
                    out.push((Tok::Label(String::from_utf8_lossy(&text).into_owned()), line));
                    at += 1;
                } else {
                    out.push((Tok::Str(text), line));
                }
            }
            b'c' if bytes.get(at + 1) == Some(&b'"') => {
                let (text, end) = quoted(bytes, at + 2, line)?;
                out.push((Tok::CStr(text), line));
                at = end;
            }
            b'.' if bytes[at..].starts_with(b"...") => {
                out.push((Tok::Ellipsis, line));
                at += 3;
            }
            _ if c.is_ascii_digit() || (matches!(c, b'-' | b'+') && bytes.get(at + 1).is_some_and(u8::is_ascii_digit)) => {
                let end = at + 1 + bytes[at + 1..].iter().take_while(|&&c| is_ident(c) || c == b'+').count();
                let text = &source[at..end];
                if bytes.get(end) == Some(&b':') {
                    out.push((Tok::Label(text.to_owned()), line));
                    at = end + 1;
                    continue;
                }
                let tok = if let Some(hex) = text.strip_prefix("0x") {
                    u64::from_str_radix(hex, 16).map_or_else(|_| Tok::Ident(text.to_owned()), Tok::Hex)
                } else if let Ok(value) = text.parse::<i128>() {
                    Tok::Int(value)
                } else if let Ok(value) = text.parse::<f64>() {
                    Tok::Fp(value)
                } else {
                    return Err(Error::at(line, format!("`{text}` is no number")));
                };
                out.push((tok, line));
                at = end;
            }
            _ if is_ident(c) || (c == b'+' && bytes.get(at + 1).is_some_and(u8::is_ascii_alphabetic)) => {
                let end = at + 1 + bytes[at + 1..].iter().take_while(|&&c| is_ident(c)).count();
                let text = source[at..end].to_owned();
                if bytes.get(end) == Some(&b':') {
                    out.push((Tok::Label(text), line));
                    at = end + 1;
                } else {
                    out.push((Tok::Ident(text), line));
                    at = end;
                }
            }
            _ => {
                out.push((Tok::Punct(c as char), line));
                at += 1;
            }
        }
    }
    out.push((Tok::Eof, line));
    Ok(out)
}
