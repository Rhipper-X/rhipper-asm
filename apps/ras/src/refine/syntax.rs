//! The C the emitter writes, read back: only what it writes, which is a small part of the language.

use std::fmt::Write as _;

use anyhow::{Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Expr {
    Name(String),
    /// A number and what follows its digits.
    Num(u64, String),
    /// A string or a character, as it is written.
    Text(String),
    Unary(&'static str, Box<Expr>),
    /// `x++` and `x--`.
    Post(&'static str, Box<Expr>),
    /// An operation of two, an assignment among them.
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Choice(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    /// `->`, or `.` where `false`.
    Member(Box<Expr>, String, bool),
    Cast(String, Box<Expr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Declared {
    pub name: String,
    /// The size of an array, and what follows it.
    pub array: Option<String>,
    pub init: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stmt {
    Declare(String, Vec<Declared>),
    /// Something taken as it is, up to its semicolon.
    Verbatim(String),
    Expr(Expr),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    Do(Vec<Stmt>, Expr),
    While(Expr, Vec<Stmt>),
    For(Option<Expr>, Option<Expr>, Option<Expr>, Vec<Stmt>),
    Switch(Expr, Vec<Stmt>),
    Case(Expr),
    Default,
    Label(String),
    Goto(String),
    Break,
    Continue,
    Return(Option<Expr>),
    Block(Vec<Stmt>),
}

#[derive(Debug, Clone)]
pub(crate) struct Param {
    pub ty: String,
    pub name: String,
    pub unused: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Function {
    pub ret: String,
    pub name: String,
    pub params: Vec<Param>,
    pub variadic: bool,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Num(u64, String),
    Text(String),
    Sign(&'static str),
    End,
}

const SIGNS: [&str; 46] = [
    "...", "<<=", ">>=", "->", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    "+", "-", "*", "/", "%", "&", "|", "^", "~", "!", "<", ">", "=", "?", ":", ";", ",", ".", "(", ")", "[", "]", "{", "}",
];
const TYPES: [&str; 14] = ["u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64", "void", "enum", "struct", "volatile", "const", "char"];

fn tokens(text: &str) -> Result<Vec<Token>> {
    let bytes = text.as_bytes();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let c = bytes[at];
        let rest = &text[at..];
        if c.is_ascii_whitespace() {
            at += 1;
        } else if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("/*") {
            at += rest.find("*/").map_or(rest.len(), |n| n + 2);
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(rest.len());
            out.push(Token::Word(rest[..end].to_owned()));
            at += end;
        } else if c.is_ascii_digit() {
            let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '.').unwrap_or(rest.len());
            let word = &rest[..end];
            let digits = word.trim_end_matches(['u', 'l', 'U', 'L']);
            let value = match digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
                Some(hex) => u64::from_str_radix(hex, 16)?,
                None => digits.parse()?,
            };
            out.push(Token::Num(value, word[digits.len()..].to_owned()));
            at += end;
        } else if c == b'"' || c == b'\'' {
            let mut end = at + 1;
            while end < bytes.len() && bytes[end] != c {
                end += 1 + usize::from(bytes[end] == b'\\');
            }
            out.push(Token::Text(text[at..=end].to_owned()));
            at = end + 1;
        } else if let Some(sign) = SIGNS.iter().find(|s| rest.starts_with(**s)) {
            out.push(Token::Sign(sign));
            at += sign.len();
        } else {
            bail!("a character the C has not: {:?}", &rest[..rest.len().min(20)]);
        }
    }
    Ok(out)
}

pub(crate) struct Parser {
    tokens: Vec<Token>,
    at: usize,
    /// The names of structures, which are types too.
    pub types: Vec<String>,
}

/// How tightly an operation of two binds; the higher, the tighter.
fn binds(sign: &str) -> Option<u8> {
    Some(match sign {
        "*" | "/" | "%" => 10,
        "+" | "-" => 9,
        "<<" | ">>" => 8,
        "<" | ">" | "<=" | ">=" => 7,
        "==" | "!=" => 6,
        "&" => 5,
        "^" => 4,
        "|" => 3,
        "&&" => 2,
        "||" => 1,
        _ => return None,
    })
}

const ASSIGN: [&str; 11] = ["=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="];

impl Parser {
    pub(crate) fn new(text: &str, types: Vec<String>) -> Result<Self> {
        Ok(Self { tokens: tokens(text)?, at: 0, types })
    }

    fn peek(&self, ahead: usize) -> &Token {
        self.tokens.get(self.at + ahead).unwrap_or(&Token::End)
    }

    fn next(&mut self) -> Token {
        let token = self.peek(0).clone();
        self.at += 1;
        token
    }

    fn is(&self, sign: &str) -> bool {
        matches!(self.peek(0), Token::Sign(s) if *s == sign)
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(0), Token::Word(w) if w == word)
    }

    fn eat(&mut self, sign: &str) -> bool {
        let there = self.is(sign);
        self.at += usize::from(there);
        there
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let there = self.is_word(word);
        self.at += usize::from(there);
        there
    }

    fn expect(&mut self, sign: &str) -> Result<()> {
        if !self.eat(sign) {
            let near: Vec<_> = self.tokens[self.at.saturating_sub(8)..(self.at + 4).min(self.tokens.len())].iter().map(show).collect();
            bail!("no `{sign}` at: {}", near.join(" "));
        }
        Ok(())
    }

    fn word(&mut self) -> Result<String> {
        match self.next() {
            Token::Word(w) => Ok(w),
            other => bail!("{} is no name", show(&other)),
        }
    }

    fn type_at(&self, ahead: usize) -> bool {
        matches!(self.peek(ahead), Token::Word(w) if TYPES.contains(&w.as_str()) || self.types.contains(w))
    }

    /// A type, with the stars and the parameters of a pointer to a function.
    fn ty(&mut self) -> Result<String> {
        let mut out = String::new();
        while self.type_at(0) {
            let word = self.word()?;
            let tagged = word == "enum" || word == "struct";
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&word);
            if tagged {
                let _ = write!(out, " {}", self.word()?);
            }
        }
        if out.is_empty() {
            bail!("{} is no type", show(self.peek(0)));
        }
        if self.is("*") {
            out.push(' ');
        }
        while self.eat("*") {
            out.push('*');
        }
        if self.is("(") && matches!(self.peek(1), Token::Sign("*")) {
            self.at += 2;
            self.expect(")")?;
            self.expect("(")?;
            let mut params = Vec::new();
            while !self.eat(")") {
                params.push(if self.eat("...") { "...".to_owned() } else { self.ty()? });
                self.eat(",");
            }
            let _ = write!(out, " (*)({})", params.join(", "));
        }
        Ok(out)
    }

    pub(crate) fn expr(&mut self) -> Result<Expr> {
        let left = self.choice()?;
        for sign in ASSIGN {
            if self.eat(sign) {
                return Ok(Expr::Binary(sign, left.into(), self.expr()?.into()));
            }
        }
        Ok(left)
    }

    fn choice(&mut self) -> Result<Expr> {
        let cond = self.binary(1)?;
        if !self.eat("?") {
            return Ok(cond);
        }
        let yes = self.expr()?;
        self.expect(":")?;
        Ok(Expr::Choice(cond.into(), yes.into(), self.choice()?.into()))
    }

    fn binary(&mut self, least: u8) -> Result<Expr> {
        let mut left = self.unary()?;
        while let Token::Sign(sign) = *self.peek(0)
            && let Some(tight) = binds(sign).filter(|&t| t >= least)
        {
            self.at += 1;
            left = Expr::Binary(sign, left.into(), self.binary(tight + 1)?.into());
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr> {
        for sign in ["++", "--", "-", "~", "!", "*", "&"] {
            if self.eat(sign) {
                return Ok(Expr::Unary(sign, self.unary()?.into()));
            }
        }
        if self.is("(") && self.type_at(1) {
            self.at += 1;
            let ty = self.ty()?;
            self.expect(")")?;
            return Ok(Expr::Cast(ty, self.unary()?.into()));
        }
        let mut value = match self.next() {
            Token::Word(w) => Expr::Name(w),
            Token::Num(n, suffix) => Expr::Num(n, suffix),
            Token::Text(t) => Expr::Text(t),
            Token::Sign("(") => {
                let inner = self.expr()?;
                self.expect(")")?;
                inner
            }
            other => bail!("{} begins no value", show(&other)),
        };
        loop {
            if self.eat("(") {
                let mut args = Vec::new();
                while !self.eat(")") {
                    args.push(self.expr()?);
                    self.eat(",");
                }
                value = Expr::Call(value.into(), args);
            } else if self.eat("[") {
                let index = self.expr()?;
                self.expect("]")?;
                value = Expr::Index(value.into(), index.into());
            } else if self.eat("->") {
                value = Expr::Member(value.into(), self.word()?, true);
            } else if self.eat(".") {
                value = Expr::Member(value.into(), self.word()?, false);
            } else if self.eat("++") {
                value = Expr::Post("++", value.into());
            } else if self.eat("--") {
                value = Expr::Post("--", value.into());
            } else {
                return Ok(value);
            }
        }
    }

    fn block(&mut self) -> Result<Vec<Stmt>> {
        if !self.eat("{") {
            return Ok(vec![self.stmt()?]);
        }
        let mut out = Vec::new();
        while !self.eat("}") {
            out.push(self.stmt()?);
        }
        Ok(out)
    }

    fn head(&mut self) -> Result<Expr> {
        self.expect("(")?;
        let cond = self.expr()?;
        self.expect(")")?;
        Ok(cond)
    }

    fn stmt(&mut self) -> Result<Stmt> {
        if self.is("{") {
            return Ok(Stmt::Block(self.block()?));
        }
        if self.eat(";") {
            return Ok(Stmt::Block(vec![]));
        }
        if self.is_word("enum") && matches!(self.peek(2), Token::Sign("{")) {
            let mut words = Vec::new();
            while !self.is(";") {
                words.push(show(&self.next()));
            }
            self.at += 1;
            return Ok(Stmt::Verbatim(words.join(" ").replace(" ,", ",")));
        }
        if self.type_at(0) {
            return self.declare();
        }
        if let (Token::Word(label), Token::Sign(":")) = (self.peek(0).clone(), self.peek(1).clone())
            && label != "default"
        {
            self.at += 2;
            return Ok(Stmt::Label(label));
        }
        if self.eat_word("if") {
            let cond = self.head()?;
            let yes = self.block()?;
            let no = if self.eat_word("else") { self.block()? } else { vec![] };
            return Ok(Stmt::If(cond, yes, no));
        }
        if self.eat_word("do") {
            let body = self.block()?;
            if !self.eat_word("while") {
                bail!("a `do` without its `while`");
            }
            let cond = self.head()?;
            self.expect(";")?;
            return Ok(Stmt::Do(body, cond));
        }
        if self.eat_word("while") {
            let cond = self.head()?;
            return Ok(Stmt::While(cond, self.block()?));
        }
        if self.eat_word("switch") {
            let value = self.head()?;
            return Ok(Stmt::Switch(value, self.block()?));
        }
        if self.eat_word("for") {
            self.expect("(")?;
            let mut parts = [None, None, None];
            for (n, part) in parts.iter_mut().enumerate() {
                let end = if n == 2 { ")" } else { ";" };
                if self.eat(end) {
                    continue;
                }
                let mut value = self.expr()?;
                while self.eat(",") {
                    value = Expr::Binary(",", value.into(), self.expr()?.into());
                }
                self.expect(end)?;
                *part = Some(value);
            }
            let [first, cond, step] = parts;
            return Ok(Stmt::For(first, cond, step, self.block()?));
        }
        if self.eat_word("case") {
            let value = self.choice()?;
            self.expect(":")?;
            return Ok(Stmt::Case(value));
        }
        let simple = if self.eat_word("default") {
            self.expect(":")?;
            return Ok(Stmt::Default);
        } else if self.eat_word("break") {
            Stmt::Break
        } else if self.eat_word("continue") {
            Stmt::Continue
        } else if self.eat_word("goto") {
            Stmt::Goto(self.word()?)
        } else if self.eat_word("return") {
            Stmt::Return(if self.is(";") { None } else { Some(self.expr()?) })
        } else {
            Stmt::Expr(self.expr()?)
        };
        self.expect(";")?;
        Ok(simple)
    }

    fn declare(&mut self) -> Result<Stmt> {
        let ty = self.ty()?;
        let mut names = Vec::new();
        loop {
            let name = self.word()?;
            let mut array = None;
            if self.eat("[") {
                let Token::Num(size, _) = self.next() else { bail!("an array of no known size") };
                self.expect("]")?;
                array = Some(format!("[{size}]"));
            }
            if self.eat_word("RA_ALIGNED") {
                let by = self.head()?;
                array = Some(format!("{} RA_ALIGNED({})", array.unwrap_or_default(), print(&by)));
            }
            self.eat_word("RA_UNUSED");
            let init = if self.eat("=") { Some(self.expr()?) } else { None };
            names.push(Declared { name, array, init });
            if !self.eat(",") {
                break;
            }
        }
        self.expect(";")?;
        Ok(Stmt::Declare(ty, names))
    }

    /// The next function; none at the end of the text.
    pub(crate) fn function(&mut self) -> Result<Option<Function>> {
        if *self.peek(0) == Token::End {
            return Ok(None);
        }
        let ret = self.ty()?;
        let name = self.word()?;
        self.expect("(")?;
        let (mut params, mut variadic) = (Vec::new(), false);
        while !self.eat(")") {
            if self.eat("...") {
                variadic = true;
                continue;
            }
            let ty = self.ty()?;
            if ty == "void" && self.is(")") {
                continue;
            }
            let name = self.word()?;
            params.push(Param { ty, name, unused: self.eat_word("RA_UNUSED") });
            self.eat(",");
        }
        let body = self.block()?;
        Ok(Some(Function { ret, name, params, variadic, body }))
    }
}

fn show(token: &Token) -> String {
    match token {
        Token::Word(w) | Token::Text(w) => w.clone(),
        Token::Num(n, suffix) => format!("{n}{suffix}"),
        Token::Sign(s) => (*s).to_owned(),
        Token::End => "the end".to_owned(),
    }
}

fn tight(e: &Expr) -> u8 {
    match e {
        Expr::Binary(",", ..) => 0,
        Expr::Binary(sign, ..) => binds(sign).map_or(1, |t| t + 2),
        Expr::Choice(..) => 2,
        Expr::Unary(..) | Expr::Cast(..) => 13,
        _ => 14,
    }
}

fn wrap(e: &Expr, least: u8) -> String {
    let text = print(e);
    if tight(e) < least { format!("({text})") } else { text }
}

pub(crate) fn print(e: &Expr) -> String {
    match e {
        Expr::Name(n) | Expr::Text(n) => n.clone(),
        Expr::Num(n, suffix) => {
            if *n >= 0x100 && !matches!(n, 1000 | 10000 | 100_000) {
                format!("{n:#X}{suffix}").replacen("0X", "0x", 1)
            } else {
                format!("{n}{suffix}")
            }
        }
        Expr::Unary(sign, inner) => {
            let text = wrap(inner, 13);
            if text.starts_with(sign.chars().next().unwrap_or(' ')) { format!("{sign}({text})") } else { format!("{sign}{text}") }
        }
        Expr::Post(sign, inner) => format!("{}{sign}", wrap(inner, 14)),
        Expr::Binary(",", a, b) => format!("{}, {}", print(a), print(b)),
        Expr::Binary(sign, a, b) if ASSIGN.contains(sign) => format!("{} {sign} {}", wrap(a, 13), print(b)),
        Expr::Binary(sign, a, b) => {
            let t = tight(e);
            // Where the order is not what everybody knows, it is written out.
            let clear = |x: &Expr, least: u8| match x {
                Expr::Binary(inner, ..) if inner != sign && matches!(*sign, "&" | "|" | "^" | "<<" | ">>" | "==" | "!=") => {
                    let known = matches!(*sign, "==" | "!=") && matches!(*inner, "+" | "-" | "*" | "/" | "%");
                    wrap(x, if known { least } else { 14 })
                }
                _ => wrap(x, least),
            };
            format!("{} {sign} {}", clear(a, t), clear(b, t + 1))
        }
        Expr::Choice(c, a, b) => format!("{} ? {} : {}", wrap(c, 3), print(a), wrap(b, 2)),
        Expr::Call(f, args) => format!("{}({})", wrap(f, 14), args.iter().map(|a| wrap(a, 1)).collect::<Vec<_>>().join(", ")),
        Expr::Index(a, n) => format!("{}[{}]", wrap(a, 14), print(n)),
        Expr::Member(a, field, arrow) => format!("{}{}{field}", wrap(a, 14), if *arrow { "->" } else { "." }),
        Expr::Cast(ty, inner) => format!("({ty}){}", wrap(inner, 13)),
    }
}

fn blank(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("    ");
    }
}

/// `type name`, where the name of a pointer to a function goes inside.
pub(crate) fn declared(ty: &str, name: &str) -> String {
    if let Some(at) = ty.find("(*)") {
        return format!("{}(*{name}){}", &ty[..at], &ty[at + 3..]);
    }
    if ty.ends_with('*') { format!("{ty}{name}") } else { format!("{ty} {name}") }
}

pub(crate) fn print_block(out: &mut String, body: &[Stmt], depth: usize) {
    for stmt in body {
        print_stmt(out, stmt, depth);
    }
}

fn print_stmt(out: &mut String, stmt: &Stmt, depth: usize) {
    match stmt {
        Stmt::Case(_) | Stmt::Default => blank(out, depth.saturating_sub(1)),
        Stmt::Label(_) => {}
        _ => blank(out, depth),
    }
    let close = |out: &mut String| {
        blank(out, depth);
        out.push('}');
    };
    match stmt {
        Stmt::Declare(ty, names) => {
            let mut parts = Vec::new();
            for (n, d) in names.iter().enumerate() {
                let stars = if n > 0 && ty.ends_with('*') { "*" } else { "" };
                let mut text = if n == 0 { declared(ty, &d.name) } else { format!("{stars}{}", d.name) };
                text.push_str(d.array.as_deref().unwrap_or(""));
                if let Some(init) = &d.init {
                    let _ = write!(text, " = {}", print(init));
                }
                parts.push(text);
            }
            let _ = write!(out, "{};", parts.join(", "));
        }
        Stmt::Verbatim(text) => {
            let _ = write!(out, "{text};");
        }
        Stmt::Expr(e) => {
            let _ = write!(out, "{};", print(e));
        }
        Stmt::If(cond, yes, no) => {
            if let ([only], []) = (&yes[..], &no[..])
                && matches!(only, Stmt::Return(_) | Stmt::Break | Stmt::Continue | Stmt::Goto(_) | Stmt::Expr(_))
            {
                let mut one = String::new();
                print_stmt(&mut one, only, 0);
                let _ = write!(out, "if ({}) {}", print(cond), one);
                return;
            }
            let _ = writeln!(out, "if ({}) {{", print(cond));
            print_block(out, yes, depth + 1);
            close(out);
            if let [again @ Stmt::If(..)] = &no[..] {
                out.push_str(" else ");
                let mut inner = String::new();
                print_stmt(&mut inner, again, depth);
                out.push_str(inner.trim_start());
                return;
            }
            if !no.is_empty() {
                out.push_str(" else {\n");
                print_block(out, no, depth + 1);
                close(out);
            }
        }
        Stmt::Do(body, cond) => {
            out.push_str("do {\n");
            print_block(out, body, depth + 1);
            close(out);
            let _ = write!(out, " while ({});", print(cond));
        }
        Stmt::While(cond, body) => {
            let _ = writeln!(out, "while ({}) {{", print(cond));
            print_block(out, body, depth + 1);
            close(out);
        }
        Stmt::For(first, cond, step, body) => {
            let part = |e: &Option<Expr>, lead: &str| e.as_ref().map_or_else(String::new, |e| format!("{lead}{}", print(e)));
            let _ = writeln!(out, "for ({};{};{}) {{", part(first, ""), part(cond, " "), part(step, " "));
            print_block(out, body, depth + 1);
            close(out);
        }
        Stmt::Switch(value, body) => {
            let _ = writeln!(out, "switch ({}) {{", print(value));
            print_block(out, body, depth + 1);
            close(out);
        }
        Stmt::Case(value) => {
            let _ = write!(out, "case {}:", print(value));
        }
        Stmt::Default => out.push_str("default:"),
        Stmt::Label(name) => {
            let _ = write!(out, "{name}:;");
        }
        Stmt::Goto(name) => {
            let _ = write!(out, "goto {name};");
        }
        Stmt::Break => out.push_str("break;"),
        Stmt::Continue => out.push_str("continue;"),
        Stmt::Return(None) => out.push_str("return;"),
        Stmt::Return(Some(value)) => {
            let _ = write!(out, "return {};", print(value));
        }
        Stmt::Block(body) if body.is_empty() => out.push(';'),
        Stmt::Block(body) => {
            out.push_str("{\n");
            print_block(out, body, depth + 1);
            close(out);
        }
    }
    out.push('\n');
}

pub(crate) fn head(f: &Function) -> String {
    let mut params: Vec<String> =
        f.params.iter().map(|p| format!("{}{}", declared(&p.ty, &p.name), if p.unused { " RA_UNUSED" } else { "" })).collect();
    if f.variadic {
        params.push("...".to_owned());
    }
    let params = if params.is_empty() { "void".to_owned() } else { params.join(", ") };
    format!("{}({params})", declared(&f.ret, &f.name))
}

pub(crate) fn print_function(f: &Function) -> String {
    let mut out = format!("{}\n{{\n", head(f));
    print_block(&mut out, &f.body, 1);
    out.push_str("}\n");
    out
}
