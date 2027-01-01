//! The C of a ROM back into what [`super::place`] puts into it.
//!
//! This reads the C that [`super::write`] writes and what somebody makes of it by hand: the same
//! statements with other numbers, more or fewer or in another order, blocks, new functions, names
//! by `#define`. It is no compiler: a statement that is not an instruction is an error that says so.

use std::collections::HashMap;
use std::path::Path;

use super::isa::{Flow, Table, compare, contrary, key};

/// Where a jump or a call goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum To {
    Label(usize),
    Name(String),
    Address(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verb {
    Goto(To),
    Call(To),
    Say(String),
    Raw(Vec<u8>),
    Label(usize),
    /// On into the function that follows.
    Next(String),
}

/// One instruction, or a place among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Op {
    pub cond: Option<String>,
    pub verb: Verb,
    /// Which encoding is asked for.
    pub which: usize,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Code {
        set: String,
        ops: Vec<Op>,
        labels: usize,
    },
    Data(Vec<u8>),
    /// Room for what does not fit where it was.
    Free(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    /// Its address and how many bytes it had; `None` for what is new.
    pub at: Option<(u32, usize)>,
    pub body: Body,
    pub file: String,
    pub line: usize,
}

/// A region with what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub at: usize,
    pub len: usize,
    pub base: u32,
    pub cpu: Option<String>,
    pub items: Vec<Item>,
}

/// The C of a ROM.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Source {
    pub console: String,
    pub size: usize,
    pub parts: Vec<Part>,
}

/// What the text of a file is read with.
struct Reader<'a> {
    text: &'a str,
    at: usize,
    file: &'a str,
    names: &'a HashMap<String, String>,
    folder: &'a Path,
}

type Result<T> = std::result::Result<T, String>;

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The text with its comments blank, so that every line stays where it is.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('/') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |e| e + 2)
        } else {
            out.push('/');
            rest = &rest[1..];
            continue;
        };
        out.extend(rest[..end].chars().map(|c| if c == '\n' { '\n' } else { ' ' }));
        rest = &rest[end..];
    }
    out + rest
}

/// The `#define`s of names without arguments.
fn defines(text: &str, names: &mut HashMap<String, String>) {
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("#define ") else { continue };
        let rest = rest.trim_start();
        let end = rest.bytes().position(|b| !word(b)).unwrap_or(rest.len());
        if !rest[end..].starts_with('(') && !rest[end..].trim().is_empty() {
            names.insert(rest[..end].to_owned(), rest[end..].trim().to_owned());
        }
    }
}

/// Reads the C in `folder`; `cpus` are the processors' tables, by their names.
pub fn read(folder: &Path, cpus: &[&'static Table]) -> Result<Source> {
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "c" || e == "h"))
        .collect();
    files.sort();
    let mut names = HashMap::new();
    let mut texts = Vec::new();
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let own = name == "retro.h" || name == "program.h" || cpus.iter().any(|c| name == format!("{}.h", c.isa.name()));
        if own {
            continue;
        }
        let text = without_comments(&std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        defines(&text, &mut names);
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("c")) {
            texts.push((name, text));
        }
    }
    let mut source = Source::default();
    for (file, text) in &texts {
        Reader { text, at: 0, file, names: &names, folder }.file(&mut source, cpus)?;
    }
    if source.console.is_empty() {
        return Err(format!("{}: no file says ROM(console, size)", folder.display()));
    }
    source.parts.sort_by_key(|p| p.at);
    Ok(source)
}

/// Reads one function by itself.
pub(super) fn one(text: &str, table: &'static Table, names: &HashMap<String, String>) -> Result<Item> {
    let text = without_comments(text);
    let mut reader = Reader { text: &text, at: 0, file: "", names, folder: Path::new("") };
    reader.item(Some(table), 1)?.ok_or_else(|| "there is no function".to_owned())
}

/// Whether the folder has the C of a ROM.
pub fn is_source(folder: &Path) -> bool {
    std::fs::read_to_string(folder.join("rom.c")).is_ok_and(|t| t.contains("ROM("))
}

/// The labels and the loops around a statement.
#[derive(Default)]
struct Body2 {
    ops: Vec<Op>,
    labels: usize,
    named: HashMap<String, usize>,
    loops: Vec<(usize, usize)>,
}

impl Body2 {
    fn label(&mut self) -> usize {
        self.labels += 1;
        self.labels - 1
    }

    fn named(&mut self, name: &str) -> usize {
        if let Some(label) = self.named.get(name) {
            return *label;
        }
        let label = self.label();
        self.named.insert(name.to_owned(), label);
        label
    }
}

impl Reader<'_> {
    fn line(&self) -> usize {
        self.text[..self.at].bytes().filter(|b| *b == b'\n').count() + 1
    }

    fn error<T>(&self, message: impl std::fmt::Display) -> Result<T> {
        Err(format!("{}:{}: {message}", self.file, self.line()))
    }

    fn space(&mut self) {
        let rest = &self.text.as_bytes()[self.at..];
        self.at += rest.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(rest.len());
    }

    fn peek(&mut self) -> &str {
        self.space();
        let rest = &self.text[self.at..];
        &rest[..rest.bytes().position(|b| !word(b)).unwrap_or(rest.len())]
    }

    fn word(&mut self) -> String {
        let found = self.peek().to_owned();
        self.at += found.len();
        found
    }

    fn next_is(&mut self, sign: &str) -> bool {
        self.space();
        self.text[self.at..].starts_with(sign)
    }

    fn take(&mut self, sign: &str) -> bool {
        let there = self.next_is(sign);
        if there {
            self.at += sign.len();
        }
        there
    }

    fn need(&mut self, sign: &str) -> Result<()> {
        if self.take(sign) { Ok(()) } else { self.error(format_args!("`{sign}` is missing")) }
    }

    /// The text up to `sign` outside every parenthesis, which is passed.
    fn until(&mut self, sign: u8) -> Result<String> {
        self.space();
        let mut depth = 0;
        for (i, b) in self.text.as_bytes()[self.at..].iter().enumerate() {
            match *b {
                b if b == sign && depth == 0 => {
                    let found = self.text[self.at..self.at + i].trim();
                    self.at += i + 1;
                    return Ok(self.expand(found, 0));
                }
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b'{' | b'}' | b';' => break,
                _ => {}
            }
        }
        self.error(format_args!("`{}` is missing", sign as char))
    }

    /// The names a `#define` gives something, put out.
    fn expand(&self, text: &str, depth: usize) -> String {
        let bytes = text.as_bytes();
        let (mut out, mut i) = (String::new(), 0);
        while i < bytes.len() {
            let end = if word(bytes[i]) { bytes[i..].iter().position(|b| !word(*b)).map_or(bytes.len(), |n| i + n) } else { i + 1 };
            // The text is ASCII but for what is inside a string or a comment.
            let token = text.get(i..end).unwrap_or(" ");
            match self.names.get(token).filter(|_| depth < 8) {
                Some(value) => out.push_str(&self.expand(value, depth + 1)),
                None => out.push_str(token),
            }
            i = end;
        }
        out
    }

    fn arguments(&mut self) -> Result<Vec<String>> {
        self.need("(")?;
        Ok(self.until(b')')?.split(',').map(|a| a.trim().to_owned()).collect())
    }

    fn number(&self, text: &str) -> Result<u32> {
        let text = text.trim().trim_end_matches(['u', 'U', 'l', 'L']);
        let (negative, text) = text.strip_prefix('-').map_or((false, text), |t| (true, t.trim()));
        let value = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            Some(digits) => u32::from_str_radix(digits, 16).ok(),
            None => text.parse().ok(),
        };
        match value {
            Some(value) if negative => Ok(value.wrapping_neg()),
            Some(value) => Ok(value),
            None => self.error(format_args!("`{text}` is no number")),
        }
    }

    fn file(&mut self, source: &mut Source, cpus: &[&'static Table]) -> Result<()> {
        let mut part = None;
        loop {
            self.space();
            if self.at >= self.text.len() {
                return Ok(());
            }
            if self.next_is("#") {
                let rest = &self.text[self.at..];
                self.at += rest.find('\n').unwrap_or(rest.len());
                continue;
            }
            let start = self.line();
            match self.peek() {
                "ROM" => {
                    self.word();
                    let given = self.arguments()?;
                    let [console, size] = &given[..] else { return self.error("ROM takes the console and the size") };
                    source.size = self.number(size)? as usize;
                    source.console.clone_from(console);
                }
                "REGION" => {
                    self.word();
                    let given = self.arguments()?;
                    let [name, at, len, base, cpu] = &given[..] else {
                        return self.error("REGION takes a name, the place in the ROM, the size, the address and the processor");
                    };
                    let (at, len, base) = (self.number(at)? as usize, self.number(len)? as usize, self.number(base)?);
                    let cpu = (cpu != "none").then(|| cpu.clone());
                    part = source.parts.iter().position(|p| p.at == at).or_else(|| {
                        source.parts.push(Part { name: name.clone(), at, len, base, cpu, items: Vec::new() });
                        Some(source.parts.len() - 1)
                    });
                }
                _ => {
                    let Some(part) = part else { return self.error("this is before the file's REGION") };
                    let part = &mut source.parts[part];
                    let table = part.cpu.as_ref().and_then(|name| cpus.iter().find(|c| c.isa.name() == name));
                    if let Some(item) = self.item(table.copied(), start)? {
                        part.items.push(item);
                    }
                }
            }
            self.take(";");
        }
    }

    /// A function or an array.
    fn item(&mut self, table: Option<&'static Table>, line: usize) -> Result<Option<Item>> {
        let mut at = None;
        if self.peek() == "AT" {
            self.word();
            let given = self.arguments()?;
            let [address, size] = &given[..] else { return self.error("AT takes the address and the size") };
            at = Some((self.number(address)?, self.number(size)? as usize));
        }
        let mut set = String::new();
        let mut name = String::new();
        let file = self.file.to_owned();
        loop {
            let next = self.word();
            if next.is_empty() {
                break;
            }
            if next == "FREE" {
                let given = self.arguments()?;
                let [name, fill] = &given[..] else { return self.error("FREE takes a name and the byte that fills it") };
                return Ok(Some(Item { name: name.clone(), at, body: Body::Free(self.number(fill)? as u8), file, line }));
            }
            if table.is_some_and(|t| t.isa.sets().contains(&next.as_str())) {
                set.clone_from(&next);
            }
            name = next;
        }
        if name.is_empty() {
            return self.error("this is neither a function nor an array");
        }
        if self.take("(") {
            self.until(b')')?;
            if self.next_is(";") {
                // A declaration.
                return Ok(None);
            }
            let Some(table) = table else { return self.error("there is no processor for a function in this region") };
            self.need("{")?;
            let mut body = Body2::default();
            self.block(table, &set, &mut body)?;
            if let Some(missing) = body.named.iter().find(|(_, l)| !body.ops.iter().any(|o| o.verb == Verb::Label(**l))) {
                return self.error(format_args!("{name} has no label {}", missing.0));
            }
            return Ok(Some(Item { name, at, body: Body::Code { set, ops: body.ops, labels: body.labels }, file, line }));
        }
        self.need("[")?;
        self.until(b']')?;
        if self.take(";") {
            return Ok(None);
        }
        self.need("=")?;
        self.need("{")?;
        let mut data = Vec::new();
        loop {
            self.space();
            if self.take("}") {
                break;
            }
            if self.take("#embed") {
                self.need("\"")?;
                let rest = &self.text[self.at..];
                let Some(end) = rest.find('"') else { return self.error("the name of the file has no end") };
                let path = self.folder.join(&rest[..end]);
                self.at += end + 1;
                match std::fs::read(&path) {
                    Ok(bytes) => data.extend(bytes),
                    Err(e) => return self.error(format_args!("{}: {e}", path.display())),
                }
                continue;
            }
            // The numbers by themselves: a ROM is millions of them.
            let rest = &self.text[self.at..];
            let end = rest.bytes().position(|b| matches!(b, b',' | b'}')).unwrap_or(rest.len());
            let expanded;
            let mut text = rest[..end].trim();
            if !text.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
                expanded = self.expand(text, 0);
                text = &expanded;
            }
            let value = self.number(text)?;
            if value > 0xff && value < 0xffff_ff80 {
                return self.error(format_args!("{text} is more than a byte"));
            }
            data.push(value as u8);
            self.at += end;
            self.take(",");
        }
        Ok(Some(Item { name, at, body: Body::Data(data), file, line }))
    }

    /// The statements up to the end of the block, which is passed.
    fn block(&mut self, table: &'static Table, set: &str, body: &mut Body2) -> Result<()> {
        while !self.take("}") {
            if self.at >= self.text.len() {
                return self.error("the function has no end");
            }
            self.statement(table, set, body)?;
        }
        Ok(())
    }

    /// The macros that pick an encoding.
    fn mark(&mut self) -> Result<usize> {
        let word = self.peek().to_owned();
        if word == "ALT" {
            self.word();
            let given = self.arguments()?;
            return Ok(self.number(&given[0])? as usize);
        }
        if let Some(n) = word.strip_prefix("LONG")
            && n.bytes().all(|b| b.is_ascii_digit())
        {
            self.word();
            return Ok(n.parse().unwrap_or(1));
        }
        Ok(0)
    }

    fn statement(&mut self, table: &'static Table, set: &str, body: &mut Body2) -> Result<()> {
        let line = self.line();
        let which = self.mark()?;
        let op = |cond: Option<String>, verb: Verb, which: usize| Op { cond, verb, which, line };
        if self.take(";") {
            return Ok(());
        }
        if self.take("{") {
            return self.block(table, set, body);
        }
        let next = self.peek().to_owned();
        match next.as_str() {
            "if" => {
                self.word();
                self.need("(")?;
                let cond = self.until(b')')?;
                let cond = self.condition(table, set, body, &cond, line);
                if !self.next_is("{") {
                    let inner = self.mark()?.max(which);
                    let verb = self.verb(body)?;
                    body.ops.push(op(Some(cond), verb, inner));
                    return Ok(());
                }
                self.need("{")?;
                let other = body.label();
                body.ops.push(op(Some(contrary(table.isa, &cond)), Verb::Goto(To::Label(other)), which));
                self.block(table, set, body)?;
                let before = self.at;
                let far = self.mark()?;
                if self.peek() == "else" {
                    self.word();
                    let end = body.label();
                    body.ops.push(op(None, Verb::Goto(To::Label(end)), far));
                    body.ops.push(op(None, Verb::Label(other), 0));
                    self.statement(table, set, body)?;
                    body.ops.push(op(None, Verb::Label(end), 0));
                } else {
                    self.at = before;
                    body.ops.push(op(None, Verb::Label(other), 0));
                }
            }
            "do" => {
                self.word();
                self.need("{")?;
                let (head, again, out) = (body.label(), body.label(), body.label());
                body.ops.push(op(None, Verb::Label(head), 0));
                body.loops.push((out, again));
                self.block(table, set, body)?;
                body.loops.pop();
                body.ops.push(op(None, Verb::Label(again), 0));
                let which = self.mark()?;
                if self.word() != "while" {
                    return self.error("`while` is missing");
                }
                self.need("(")?;
                let cond = self.until(b')')?;
                self.need(";")?;
                let cond = self.condition(table, set, body, &cond, line);
                body.ops.push(op(Some(cond), Verb::Goto(To::Label(head)), which));
                body.ops.push(op(None, Verb::Label(out), 0));
            }
            "for" => {
                self.word();
                self.need("(")?;
                self.need(";")?;
                self.need(";")?;
                self.need(")")?;
                self.need("{")?;
                let (head, out) = (body.label(), body.label());
                body.ops.push(op(None, Verb::Label(head), 0));
                body.loops.push((out, head));
                self.block(table, set, body)?;
                body.loops.pop();
                body.ops.push(op(None, Verb::Goto(To::Label(head)), which));
                body.ops.push(op(None, Verb::Label(out), 0));
            }
            "while" => {
                self.word();
                self.need("(")?;
                let cond = self.until(b')')?;
                self.need("{")?;
                let (head, out) = (body.label(), body.label());
                body.ops.push(op(None, Verb::Label(head), 0));
                let cond = self.condition(table, set, body, &cond, line);
                body.ops.push(op(Some(contrary(table.isa, &cond)), Verb::Goto(To::Label(out)), 0));
                body.loops.push((out, head));
                self.block(table, set, body)?;
                body.loops.pop();
                body.ops.push(op(None, Verb::Goto(To::Label(head)), 0));
                body.ops.push(op(None, Verb::Label(out), 0));
            }
            _ => {
                let start = self.at;
                if !next.is_empty() && !next.starts_with(|c: char| c.is_ascii_digit()) {
                    self.word();
                    if self.next_is(":") {
                        self.at += 1;
                        let label = body.named(&next);
                        body.ops.push(op(None, Verb::Label(label), 0));
                        return Ok(());
                    }
                    self.at = start;
                }
                let verb = self.verb(body)?;
                body.ops.push(op(None, verb, which));
            }
        }
        Ok(())
    }

    /// A statement that goes somewhere, or says an instruction.
    fn verb(&mut self, body: &mut Body2) -> Result<Verb> {
        let next = self.peek().to_owned();
        Ok(match next.as_str() {
            "goto" => {
                self.word();
                let name = self.until(b';')?;
                Verb::Goto(To::Label(body.named(&name)))
            }
            "break" | "continue" => {
                self.word();
                self.need(";")?;
                let Some((out, again)) = body.loops.last() else { return self.error(format_args!("`{next}` outside a loop")) };
                Verb::Goto(To::Label(if next == "break" { *out } else { *again }))
            }
            "JUMP" | "NEXT" => {
                self.word();
                let given = self.arguments()?;
                self.need(";")?;
                if next == "NEXT" { Verb::Next(given[0].clone()) } else { Verb::Goto(To::Name(given[0].clone())) }
            }
            "UNKNOWN" => {
                self.until(b';')?;
                Verb::Raw(Vec::new())
            }
            "RAW" => {
                self.word();
                let given = self.arguments()?;
                self.need(";")?;
                Verb::Raw(given.iter().map(|g| self.number(g).map(|n| n as u8)).collect::<Result<_>>()?)
            }
            "JUMP_TO" | "CALL_TO" => {
                let start = self.at;
                self.word();
                let given = self.arguments()?;
                // An address that is worked out is an instruction of its own.
                let Ok(address) = self.number(&given.join(",")) else {
                    self.at = start;
                    return Ok(Verb::Say(self.until(b';')?));
                };
                self.need(";")?;
                if next == "JUMP_TO" { Verb::Goto(To::Address(address)) } else { Verb::Call(To::Address(address)) }
            }
            _ => {
                let text = self.until(b';')?;
                if text.is_empty() {
                    return self.error("a statement is missing");
                }
                Verb::Say(text)
            }
        })
    }

    /// The condition as the processor has it: a comparison becomes the instruction that compares
    /// and what it leaves in the flags.
    fn condition(&self, table: &'static Table, set: &str, body: &mut Body2, cond: &str, line: usize) -> String {
        let isa = table.isa;
        let other = contrary(isa, cond);
        if table.has(set, Flow::Goto, Some(cond), "") || table.has(set, Flow::Goto, Some(&other), "") {
            return cond.to_owned();
        }
        let say = |text: String| Op { cond: None, verb: Verb::Say(text), which: 0, line };
        for register in isa.tellers() {
            for (flag, told) in isa.told() {
                if key(&[], &told.replace('R', register)) != key(&[], cond) {
                    continue;
                }
                // A label nothing goes to is no other way to here.
                let goes = |l: usize| body.ops.iter().any(|o| o.verb == Verb::Goto(To::Label(l))) || body.named.values().any(|n| *n == l);
                let last = body.ops.iter().rev().find(|o| !matches!(o.verb, Verb::Label(l) if !goes(l)));
                let before = match last {
                    Some(Op { cond: None, verb: Verb::Say(text), .. }) => table.tells(set, text),
                    _ => None,
                };
                if before != Some(*register)
                    && let Some(test) = isa.test(register)
                {
                    body.ops.push(say(test));
                }
                return (*flag).to_owned();
            }
        }
        if let Some((left, operator, right)) = compare(cond) {
            for (function, conds) in isa.compares() {
                for (flag, how) in conds.iter().filter(|(_, o)| o.ends_with(operator)) {
                    let around = how.trim_end_matches(['<', '>', '=', '!']);
                    if how.len() != around.len() + operator.len() {
                        continue;
                    }
                    // Without what both sides are in.
                    let bare = |side: &str| match around {
                        "" => Some(side.to_owned()),
                        _ => Some(side.strip_prefix(around)?.strip_prefix('(')?.strip_suffix(')')?.to_owned()),
                    };
                    let text = match (right, bare(left), bare(right)) {
                        ("0", Some(left), _) => format!("{function}({left})"),
                        (_, Some(left), Some(right)) => format!("{function}({left}, {right})"),
                        _ => continue,
                    };
                    if table.has(set, Flow::On, None, &text) {
                        body.ops.push(say(text));
                        return (*flag).to_owned();
                    }
                }
            }
        }
        cond.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_leave_the_lines() {
        assert_eq!(without_comments("a // b\nc /* d\n */ e / f"), "a     \nc     \n    e / f");
    }

    #[test]
    fn defines_with_arguments_are_no_names() {
        let mut names = HashMap::new();
        defines("#define U8(a) x\n#define lives U8(0x0736)\n#define ONLY", &mut names);
        assert_eq!(names, HashMap::from([("lives".to_owned(), "U8(0x0736)".to_owned())]));
    }
}
