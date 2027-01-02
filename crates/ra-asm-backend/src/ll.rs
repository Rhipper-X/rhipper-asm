//! The reader of LLVM's textual IR: a source to a [`Module`], or the line and the construct the
//! back end does not take.

use std::collections::HashMap;

use crate::Error;
use crate::ir::{Attrs, BinOp, Block, CastOp, Const, FPred, Function, Global, IPred, Inst, InstKind, Layout, Module, Param, Type, Value};
use crate::lex::{Tok, lex};

/// The words that start a constant where an attribute could also stand.
const VALUE_WORDS: &[&str] = &[
    "true",
    "false",
    "null",
    "undef",
    "poison",
    "zeroinitializer",
    "none",
    "getelementptr",
    "ptrtoint",
    "inttoptr",
    "bitcast",
    "addrspacecast",
    "add",
    "sub",
    "mul",
    "shl",
    "xor",
    "and",
    "or",
    "icmp",
    "fcmp",
    "select",
    "trunc",
    "zext",
    "sext",
    "splat",
    "asm",
    "blockaddress",
    "dso_local_equivalent",
    "no_cfi",
];

/// The attributes of an argument that change how it is passed, none of which the back end has.
const REFUSED_ATTRS: &[&str] = &["byval", "byref", "inalloca", "preallocated", "nest", "inreg", "swiftself", "swifterror", "swiftasync"];

/// The words before a function's or a global's type that say nothing the back end acts on.
const LINKAGE_WORDS: &[&str] = &[
    "external",
    "weak",
    "weak_odr",
    "linkonce",
    "linkonce_odr",
    "common",
    "available_externally",
    "extern_weak",
    "dso_local",
    "dso_preemptable",
    "default",
    "hidden",
    "protected",
    "unnamed_addr",
    "local_unnamed_addr",
    "ccc",
    "fastcc",
    "coldcc",
    "noundef",
    "nonnull",
    "noalias",
];

fn is_type_word(word: &str) -> bool {
    matches!(
        word,
        "void" | "float" | "double" | "ptr" | "label" | "metadata" | "half" | "bfloat" | "fp128" | "x86_fp80" | "ppc_fp128" | "token"
    ) || word.strip_prefix('i').is_some_and(|bits| !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit()))
}

/// The names of a function being read: its locals and its blocks, numbered as they are met.
#[derive(Default)]
struct Names {
    locals: HashMap<String, u32>,
    labels: HashMap<String, u32>,
    /// The block each label number names, once its block is met.
    blocks: Vec<Option<u32>>,
}

impl Names {
    fn local(&mut self, name: &str) -> u32 {
        let next = self.locals.len() as u32;
        *self.locals.entry(name.to_owned()).or_insert(next)
    }

    fn label(&mut self, name: &str) -> u32 {
        let next = self.labels.len() as u32;
        let id = *self.labels.entry(name.to_owned()).or_insert(next);
        if id == next {
            self.blocks.push(None);
        }
        id
    }
}

struct Parser {
    toks: Vec<(Tok, u32)>,
    at: usize,
    module: Module,
    names: Names,
    /// Whether the function being read has had a `volatile` load or store.
    volatile: bool,
}

type Res<T> = Result<T, Error>;

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.at].0
    }

    fn line(&self) -> u32 {
        self.toks[self.at].1
    }

    /// The line of the token before this one.
    fn last_line(&self) -> u32 {
        self.toks[self.at.saturating_sub(1)].1
    }

    fn next(&mut self) -> Tok {
        let tok = self.toks[self.at].0.clone();
        if self.at + 1 < self.toks.len() {
            self.at += 1;
        }
        tok
    }

    fn err<T>(&self, message: impl Into<String>) -> Res<T> {
        Err(Error::at(self.line(), message))
    }

    fn describe(tok: &Tok) -> String {
        match tok {
            Tok::Local(name) => format!("%{name}"),
            Tok::Global(name) => format!("@{name}"),
            Tok::Meta(name) => format!("!{name}"),
            Tok::Group => "an attribute group".to_owned(),
            Tok::Ident(name) => format!("`{name}`"),
            Tok::Label(name) => format!("the label {name}"),
            Tok::Int(value) => value.to_string(),
            Tok::Hex(value) => format!("{value:#x}"),
            Tok::Fp(value) => value.to_string(),
            Tok::Str(_) | Tok::CStr(_) => "a string".to_owned(),
            Tok::Punct(c) => format!("`{c}`"),
            Tok::Ellipsis => "`...`".to_owned(),
            Tok::Eof => "the end of the source".to_owned(),
        }
    }

    fn unexpected<T>(&self, wanted: &str) -> Res<T> {
        self.err(format!("{} where {wanted} is expected", Self::describe(self.peek())))
    }

    fn is_punct(&self, c: char) -> bool {
        *self.peek() == Tok::Punct(c)
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.is_punct(c);
        if found {
            self.next();
        }
        found
    }

    fn expect(&mut self, c: char) -> Res<()> {
        if self.eat(c) { Ok(()) } else { self.unexpected(&format!("`{c}`")) }
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Tok::Ident(name) if name == word)
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.is_word(word);
        if found {
            self.next();
        }
        found
    }

    fn expect_word(&mut self, word: &str) -> Res<()> {
        if self.eat_word(word) { Ok(()) } else { self.unexpected(&format!("`{word}`")) }
    }

    fn word(&self) -> Option<&str> {
        match self.peek() {
            Tok::Ident(name) => Some(name),
            _ => None,
        }
    }

    /// Skips what is between a bracket and the one that closes it; the opening one is read.
    fn skip_group(&mut self, open: char, close: char) -> Res<()> {
        let mut depth = 1;
        while depth > 0 {
            match self.next() {
                Tok::Punct(c) if c == open => depth += 1,
                Tok::Punct(c) if c == close => depth -= 1,
                Tok::Eof => return self.err(format!("`{open}` with no `{close}`")),
                _ => {}
            }
        }
        Ok(())
    }

    fn skip_line(&mut self, line: u32) {
        while self.line() == line && *self.peek() != Tok::Eof {
            self.next();
        }
    }

    fn int(&mut self) -> Res<u64> {
        if let Tok::Int(value) = self.next() {
            Ok(value as u64)
        } else {
            self.at -= 1;
            self.unexpected("a number")
        }
    }

    fn ty(&mut self) -> Res<Type> {
        let ty = match self.next() {
            Tok::Ident(word) => match word.as_str() {
                "void" => Type::Void,
                "float" => Type::Float,
                "double" => Type::Double,
                "label" => Type::Label,
                "ptr" => {
                    if self.eat_word("addrspace") {
                        self.expect('(')?;
                        if self.int()? != 0 {
                            return self.err("a pointer of an address space other than 0");
                        }
                        self.expect(')')?;
                    }
                    Type::Ptr
                }
                _ => match word.strip_prefix('i').and_then(|bits| bits.parse::<u32>().ok()) {
                    Some(bits) if bits > 0 => Type::Int(bits),
                    _ => {
                        self.at -= 1;
                        return self.err(format!("the type `{word}`"));
                    }
                },
            },
            Tok::Local(name) => Type::Named(name),
            Tok::Punct('[') => {
                let count = self.int()?;
                self.expect_word("x")?;
                let element = self.ty()?;
                self.expect(']')?;
                Type::Array(count, Box::new(element))
            }
            Tok::Punct('{') => Type::Struct(self.fields()?, false),
            Tok::Punct('<') => {
                if !self.eat('{') {
                    return self.err("a vector type");
                }
                let fields = self.fields()?;
                self.expect('>')?;
                Type::Struct(fields, true)
            }
            _ => {
                self.at -= 1;
                return self.unexpected("a type");
            }
        };
        if self.is_punct('*') {
            return self.err("a typed pointer; the reader takes opaque pointers (`ptr`)");
        }
        Ok(ty)
    }

    /// The fields of a struct type, after its `{`.
    fn fields(&mut self) -> Res<Vec<Type>> {
        let mut fields = Vec::new();
        if self.eat('}') {
            return Ok(fields);
        }
        loop {
            fields.push(self.ty()?);
            if !self.eat(',') {
                self.expect('}')?;
                return Ok(fields);
            }
        }
    }

    /// The attributes before a type or between a type and its value: those that say how a narrow
    /// value is widened or where a result goes are kept, those that change how an argument is
    /// passed are refused, and the rest say nothing that changes the code.
    fn attrs(&mut self) -> Res<Attrs> {
        let mut attrs = Attrs::default();
        loop {
            match self.peek() {
                Tok::Ident(word) if !is_type_word(word) && !VALUE_WORDS.contains(&word.as_str()) && !word.starts_with("f0x") => {
                    let word = word.clone();
                    if REFUSED_ATTRS.contains(&word.as_str()) {
                        return self.err(format!("the attribute `{word}`"));
                    }
                    self.next();
                    match word.as_str() {
                        "signext" => attrs.signext = true,
                        "zeroext" => attrs.zeroext = true,
                        "sret" => attrs.sret = true,
                        "align" => {
                            if matches!(self.peek(), Tok::Int(_)) {
                                self.next();
                            }
                        }
                        _ => {}
                    }
                    if self.eat('(') {
                        self.skip_group('(', ')')?;
                    }
                }
                Tok::Str(_) => {
                    self.next();
                    if self.eat('=') {
                        self.next();
                    }
                }
                _ => return Ok(attrs),
            }
        }
    }

    fn typed_const(&mut self) -> Res<(Type, Const)> {
        let ty = self.ty()?;
        let value = self.constant(&ty)?;
        Ok((ty, value))
    }

    /// The newest printer's words for an infinity and for what is no number: `+inf`, `+qnan`, and
    /// with the bits of the fraction below its highest one `+nan(0x5)` and, signalling,
    /// `+snan(0x5)`.
    fn no_number(&mut self, ty: &Type, word: &str, line: u32) -> Res<Const> {
        let fraction = if *ty == Type::Float { 23 } else { 52 };
        let quiet = 1u64 << (fraction - 1);
        let (negative, kind) = (word.starts_with('-'), &word[1..]);
        let refuse = || Error::at(line, format!("the constant `{word}` of this type"));
        let mut low = 0;
        if matches!(kind, "nan" | "snan") {
            self.expect('(')?;
            let Tok::Hex(bits) = self.next() else { return Err(refuse()) };
            self.expect(')')?;
            low = bits;
        }
        // A constant is kept as a double, and making one of a signalling single quiets it.
        if low >= quiet || (kind == "snan" && (low == 0 || *ty == Type::Float)) {
            return Err(refuse());
        }
        let low = if matches!(kind, "nan" | "qnan") { low | quiet } else { low };
        // A double has the single's fraction at its top.
        let bits = u64::from(negative) << 63 | 0x7ff << 52 | low << (52 - fraction);
        Ok(Const::Float(f64::from_bits(bits)))
    }

    fn constant(&mut self, ty: &Type) -> Res<Const> {
        let line = self.line();
        Ok(match self.next() {
            Tok::Int(value) => match ty {
                // A whole number written for a floating-point type: the nearest the type holds.
                #[allow(clippy::cast_precision_loss)]
                Type::Float | Type::Double => Const::Float(value as f64),
                Type::Int(bits) if *bits < 64 => Const::Int(value as u64 & ((1u64 << bits) - 1)),
                // A constant keeps 64 bits where those hold it with nothing but zeros above.
                Type::Int(bits @ 65..=128) if !(0..=i128::from(u64::MAX)).contains(&value) => {
                    Const::Wide(value as u128 & (u128::MAX >> (128 - bits)))
                }
                Type::Int(bits) if *bits > 64 && !(0..=i128::from(u64::MAX)).contains(&value) => {
                    return Err(Error::at(line, format!("a constant of type i{bits} that 64 bits without a sign do not hold")));
                }
                _ => Const::Int(value as u64),
            },
            Tok::Fp(value) => Const::Float(value),
            Tok::Hex(bits) => Const::Float(f64::from_bits(bits)),
            Tok::Global(name) => Const::Global(name),
            Tok::CStr(bytes) => Const::Bytes(bytes),
            Tok::Punct('[') => Const::Agg(self.elements(']')?),
            Tok::Punct('{') => Const::Agg(self.elements('}')?),
            Tok::Punct('<') => {
                if !self.eat('{') {
                    return Err(Error::at(line, "a vector constant"));
                }
                let fields = self.elements('}')?;
                self.expect('>')?;
                Const::Agg(fields)
            }
            Tok::Ident(word) => match word.as_str() {
                "true" => Const::Int(1),
                "false" => Const::Int(0),
                "null" => Const::Null,
                "zeroinitializer" => Const::Zero,
                "undef" | "poison" => Const::Undef,
                "+inf" | "-inf" | "+qnan" | "-qnan" | "+nan" | "-nan" | "+snan" | "-snan" if matches!(ty, Type::Float | Type::Double) => {
                    self.no_number(ty, &word, line)?
                }
                // The newer printer's form of a number it cannot write in decimal: the bits
                // of the value in its own type, eight digits for a single and sixteen for a
                // double.
                bits if bits.starts_with("f0x") => {
                    let digits = &bits[3..];
                    let value = u64::from_str_radix(digits, 16).ok();
                    match (ty, digits.len(), value) {
                        (Type::Float, 8, Some(value)) => Const::Float(f64::from(f32::from_bits(value as u32))),
                        (Type::Double, 16, Some(value)) => Const::Float(f64::from_bits(value)),
                        _ => return Err(Error::at(line, format!("the constant `{bits}`, which is not the bits of its type"))),
                    }
                }
                "getelementptr" => {
                    while self.word().is_some_and(|w| matches!(w, "inbounds" | "nuw" | "nusw" | "inrange")) {
                        let ranged = self.is_word("inrange");
                        self.next();
                        if ranged && self.eat('(') {
                            self.skip_group('(', ')')?;
                        }
                    }
                    self.expect('(')?;
                    let base_ty = self.ty()?;
                    self.expect(',')?;
                    let (_, base) = self.typed_const()?;
                    let mut indices = Vec::new();
                    while self.eat(',') {
                        self.eat_word("inrange");
                        indices.push(self.typed_const()?);
                    }
                    self.expect(')')?;
                    Const::Gep { base_ty, base: Box::new(base), indices }
                }
                "add" | "sub" => {
                    self.flags(&["nuw", "nsw"]);
                    self.expect('(')?;
                    let (left, a) = self.typed_const()?;
                    self.expect(',')?;
                    let (right, b) = self.typed_const()?;
                    self.expect(')')?;
                    // Of 32 bits, or of a pointer's, which are the same unless the layout says 64.
                    let bits = 8 * self.module.layout.ptr_bytes as u32;
                    if left != *ty || right != *ty || !(*ty == Type::Int(32) || *ty == Type::Int(bits)) {
                        return Err(Error::at(line, format!("a constant `{word}` that is not of 32 bits or of a pointer's")));
                    }
                    Const::Arith { sub: word == "sub", a: Box::new(a), b: Box::new(b) }
                }
                "ptrtoint" | "inttoptr" | "bitcast" => {
                    self.expect('(')?;
                    let (from, inner) = self.typed_const()?;
                    self.expect_word("to")?;
                    let to = self.ty()?;
                    self.expect(')')?;
                    // Between a pointer and an integer of its size, which is 32 bits unless the
                    // layout before this line says 64.
                    let bits = 8 * self.module.layout.ptr_bytes as u32;
                    let word_sized = |ty: &Type| *ty == Type::Ptr || *ty == Type::Int(bits);
                    if !word_sized(&from) || !word_sized(&to) {
                        return Err(Error::at(line, format!("a constant `{word}` between types that are not of {bits} bits")));
                    }
                    Const::Cast(Box::new(inner))
                }
                _ => return Err(Error::at(line, format!("the constant `{word}`"))),
            },
            tok => return Err(Error::at(line, format!("{} where a constant is expected", Self::describe(&tok)))),
        })
    }

    /// The typed elements of an aggregate constant, to its closing bracket.
    fn elements(&mut self, close: char) -> Res<Vec<(Type, Const)>> {
        let mut out = Vec::new();
        if self.eat(close) {
            return Ok(out);
        }
        loop {
            out.push(self.typed_const()?);
            if !self.eat(',') {
                self.expect(close)?;
                return Ok(out);
            }
        }
    }

    fn value(&mut self, ty: &Type) -> Res<Value> {
        if let Tok::Local(name) = self.peek() {
            let id = self.names.local(&name.clone());
            self.next();
            return Ok(Value::Local(id));
        }
        Ok(Value::Const(self.constant(ty)?))
    }

    fn typed_value(&mut self) -> Res<(Type, Value)> {
        let ty = self.ty()?;
        let value = self.value(&ty)?;
        Ok((ty, value))
    }

    fn label(&mut self) -> Res<u32> {
        self.expect_word("label")?;
        if let Tok::Local(name) = self.next() {
            Ok(self.names.label(&name))
        } else {
            self.at -= 1;
            self.unexpected("a block's name")
        }
    }

    /// The indices of an `extractvalue` or an `insertvalue`, each after a comma.
    fn path(&mut self) -> Res<Vec<u32>> {
        let mut path = Vec::new();
        while self.is_punct(',') && matches!(self.toks[self.at + 1].0, Tok::Int(_)) {
            self.next();
            path.push(self.int()? as u32);
        }
        if path.is_empty() { self.unexpected("an index") } else { Ok(path) }
    }

    /// `, align N`, when it is next.
    fn align(&mut self) -> Res<Option<u64>> {
        if self.is_punct(',') && matches!(&self.toks[self.at + 1].0, Tok::Ident(word) if word == "align") {
            self.at += 2;
            return Ok(Some(self.int()?));
        }
        Ok(None)
    }

    /// What may follow an instruction on its line and says nothing that changes the code:
    /// metadata, groups of attributes, and the attributes of a call.
    fn trailer(&mut self, line: u32) -> Res<()> {
        while self.line() == line {
            match self.peek() {
                Tok::Eof => break,
                Tok::Punct(',' | '=') | Tok::Meta(_) | Tok::Group | Tok::Ident(_) | Tok::Str(_) | Tok::Int(_) => {
                    self.next();
                }
                Tok::Punct('(') => {
                    self.next();
                    self.skip_group('(', ')')?;
                }
                Tok::Punct('{') => {
                    self.next();
                    self.skip_group('{', '}')?;
                }
                Tok::Punct('[') => return self.err("an operand bundle"),
                _ => return self.unexpected("the end of the instruction"),
            }
        }
        Ok(())
    }

    fn flags(&mut self, flags: &[&str]) {
        while self.word().is_some_and(|word| flags.contains(&word)) {
            self.next();
        }
    }

    fn instruction(&mut self) -> Res<Inst> {
        const FAST_MATH: &[&str] = &["fast", "nnan", "ninf", "nsz", "arcp", "contract", "afn", "reassoc"];
        let line = self.line();
        let dst = if let Tok::Local(name) = self.peek() {
            let id = self.names.local(&name.clone());
            self.next();
            self.expect('=')?;
            Some(id)
        } else {
            None
        };
        let Tok::Ident(op) = self.next() else {
            self.at -= 1;
            return self.unexpected("an instruction");
        };
        let bin = |op| Some(op);
        let binary = match op.as_str() {
            "add" => bin(BinOp::Add),
            "sub" => bin(BinOp::Sub),
            "mul" => bin(BinOp::Mul),
            "udiv" => bin(BinOp::UDiv),
            "sdiv" => bin(BinOp::SDiv),
            "urem" => bin(BinOp::URem),
            "srem" => bin(BinOp::SRem),
            "and" => bin(BinOp::And),
            "or" => bin(BinOp::Or),
            "xor" => bin(BinOp::Xor),
            "shl" => bin(BinOp::Shl),
            "lshr" => bin(BinOp::LShr),
            "ashr" => bin(BinOp::AShr),
            "fadd" => bin(BinOp::FAdd),
            "fsub" => bin(BinOp::FSub),
            "fmul" => bin(BinOp::FMul),
            "fdiv" => bin(BinOp::FDiv),
            "frem" => bin(BinOp::FRem),
            _ => None,
        };
        let cast = match op.as_str() {
            "trunc" => Some(CastOp::Trunc),
            "zext" => Some(CastOp::ZExt),
            "sext" => Some(CastOp::SExt),
            "ptrtoint" => Some(CastOp::PtrToInt),
            "inttoptr" => Some(CastOp::IntToPtr),
            "bitcast" => Some(CastOp::Bitcast),
            "sitofp" => Some(CastOp::SIToFP),
            "uitofp" => Some(CastOp::UIToFP),
            "fptosi" => Some(CastOp::FPToSI),
            "fptoui" => Some(CastOp::FPToUI),
            "fpext" => Some(CastOp::FPExt),
            "fptrunc" => Some(CastOp::FPTrunc),
            _ => None,
        };
        let kind = if let Some(op) = binary {
            self.flags(&["nuw", "nsw", "exact", "disjoint"]);
            self.flags(FAST_MATH);
            let ty = self.ty()?;
            let a = self.value(&ty)?;
            self.expect(',')?;
            let b = self.value(&ty)?;
            InstKind::Bin { op, ty, a, b }
        } else if let Some(op) = cast {
            self.flags(&["nuw", "nsw", "nneg"]);
            self.flags(FAST_MATH);
            let (from, value) = self.typed_value()?;
            self.expect_word("to")?;
            let to = self.ty()?;
            InstKind::Cast { op, from, value, to }
        } else {
            match op.as_str() {
                "fneg" => {
                    self.flags(FAST_MATH);
                    let (ty, a) = self.typed_value()?;
                    InstKind::FNeg { ty, a }
                }
                "freeze" => {
                    let (ty, value) = self.typed_value()?;
                    InstKind::Cast { op: CastOp::Freeze, from: ty.clone(), value, to: ty }
                }
                "icmp" => {
                    self.flags(&["samesign"]);
                    let Tok::Ident(word) = self.next() else { return Err(Error::at(line, "an icmp with no predicate")) };
                    let pred = match word.as_str() {
                        "eq" => IPred::Eq,
                        "ne" => IPred::Ne,
                        "ugt" => IPred::Ugt,
                        "uge" => IPred::Uge,
                        "ult" => IPred::Ult,
                        "ule" => IPred::Ule,
                        "sgt" => IPred::Sgt,
                        "sge" => IPred::Sge,
                        "slt" => IPred::Slt,
                        "sle" => IPred::Sle,
                        _ => return Err(Error::at(line, format!("the icmp predicate `{word}`"))),
                    };
                    let ty = self.ty()?;
                    let a = self.value(&ty)?;
                    self.expect(',')?;
                    let b = self.value(&ty)?;
                    InstKind::ICmp { pred, ty, a, b }
                }
                "fcmp" => {
                    self.flags(FAST_MATH);
                    let Tok::Ident(word) = self.next() else { return Err(Error::at(line, "an fcmp with no predicate")) };
                    let pred = match word.as_str() {
                        "false" => FPred::False,
                        "oeq" => FPred::Oeq,
                        "ogt" => FPred::Ogt,
                        "oge" => FPred::Oge,
                        "olt" => FPred::Olt,
                        "ole" => FPred::Ole,
                        "one" => FPred::One,
                        "ord" => FPred::Ord,
                        "ueq" => FPred::Ueq,
                        "ugt" => FPred::Ugt,
                        "uge" => FPred::Uge,
                        "ult" => FPred::Ult,
                        "ule" => FPred::Ule,
                        "une" => FPred::Une,
                        "uno" => FPred::Uno,
                        "true" => FPred::True,
                        _ => return Err(Error::at(line, format!("the fcmp predicate `{word}`"))),
                    };
                    let ty = self.ty()?;
                    let a = self.value(&ty)?;
                    self.expect(',')?;
                    let b = self.value(&ty)?;
                    InstKind::FCmp { pred, ty, a, b }
                }
                "select" => {
                    self.flags(FAST_MATH);
                    let (cond_ty, cond) = self.typed_value()?;
                    if cond_ty != Type::Int(1) {
                        return Err(Error::at(line, "a select whose condition is no i1"));
                    }
                    self.expect(',')?;
                    let (ty, a) = self.typed_value()?;
                    self.expect(',')?;
                    let (_, b) = self.typed_value()?;
                    InstKind::Select { cond, ty, a, b }
                }
                "phi" => {
                    self.flags(FAST_MATH);
                    let ty = self.ty()?;
                    let mut incoming = Vec::new();
                    loop {
                        self.expect('[')?;
                        let value = self.value(&ty)?;
                        self.expect(',')?;
                        let Tok::Local(name) = self.next() else { return Err(Error::at(line, "a phi with no block's name")) };
                        incoming.push((value, self.names.label(&name)));
                        self.expect(']')?;
                        if !(self.is_punct(',') && matches!(self.toks[self.at + 1].0, Tok::Punct('['))) {
                            break;
                        }
                        self.next();
                    }
                    InstKind::Phi { ty, incoming }
                }
                "br" => {
                    if self.is_word("label") {
                        InstKind::Br(self.label()?)
                    } else {
                        let (_, cond) = self.typed_value()?;
                        self.expect(',')?;
                        let then = self.label()?;
                        self.expect(',')?;
                        let otherwise = self.label()?;
                        InstKind::CondBr { cond, then, otherwise }
                    }
                }
                "switch" => {
                    let (ty, value) = self.typed_value()?;
                    self.expect(',')?;
                    let default = self.label()?;
                    self.expect('[')?;
                    let mut cases = Vec::new();
                    while !self.eat(']') {
                        let (case_ty, case) = self.typed_const()?;
                        let Const::Int(case) = case else { return Err(Error::at(line, "a switch case that is no number")) };
                        let _ = case_ty;
                        self.expect(',')?;
                        cases.push((case, self.label()?));
                    }
                    InstKind::Switch { ty, value, default, cases }
                }
                "ret" => {
                    if self.eat_word("void") {
                        InstKind::Ret(None)
                    } else {
                        InstKind::Ret(Some(self.typed_value()?))
                    }
                }
                "unreachable" => InstKind::Unreachable,
                "load" => {
                    self.volatile |= self.eat_word("volatile");
                    let ty = self.ty()?;
                    self.expect(',')?;
                    let (_, ptr) = self.typed_value()?;
                    let align = self.align()?;
                    InstKind::Load { ty, ptr, align }
                }
                "store" => {
                    self.volatile |= self.eat_word("volatile");
                    let (ty, value) = self.typed_value()?;
                    self.expect(',')?;
                    let (_, ptr) = self.typed_value()?;
                    let align = self.align()?;
                    InstKind::Store { ty, value, ptr, align }
                }
                "alloca" => {
                    if self.is_word("inalloca") {
                        return self.err("an `inalloca` alloca");
                    }
                    let ty = self.ty()?;
                    let mut count = None;
                    if self.is_punct(',') && matches!(&self.toks[self.at + 1].0, Tok::Ident(word) if is_type_word(word)) {
                        self.next();
                        count = Some(self.typed_value()?);
                    }
                    let align = self.align()?;
                    InstKind::Alloca { ty, count, align }
                }
                "getelementptr" => {
                    self.flags(&["inbounds", "nuw", "nusw"]);
                    let base_ty = self.ty()?;
                    self.expect(',')?;
                    let (_, ptr) = self.typed_value()?;
                    let mut indices = Vec::new();
                    while self.is_punct(',') && !matches!(self.toks[self.at + 1].0, Tok::Meta(_)) {
                        self.next();
                        indices.push(self.typed_value()?);
                    }
                    InstKind::Gep { base_ty, ptr, indices }
                }
                "call" | "tail" | "musttail" | "notail" => {
                    if op != "call" {
                        self.expect_word("call")?;
                    }
                    self.flags(FAST_MATH);
                    if let Some(word) = self.word()
                        && (word == "cc" || (word.ends_with("cc") && !matches!(word, "ccc" | "fastcc" | "coldcc")))
                    {
                        return self.err(format!("the calling convention `{word}`"));
                    }
                    self.flags(&["ccc", "fastcc", "coldcc"]);
                    let ret_attrs = self.attrs()?;
                    let ret = self.ty()?;
                    // The type of the function, which a call of one with a variable number of
                    // arguments states.
                    let mut variadic = false;
                    if self.eat('(') {
                        let mut depth = 1;
                        while depth > 0 {
                            match self.next() {
                                Tok::Punct('(') => depth += 1,
                                Tok::Punct(')') => depth -= 1,
                                Tok::Ellipsis => variadic = true,
                                Tok::Eof => return self.err("`(` with no `)`"),
                                _ => {}
                            }
                        }
                    }
                    let callee = match self.next() {
                        Tok::Global(name) => Value::Const(Const::Global(name)),
                        Tok::Local(name) => Value::Local(self.names.local(&name)),
                        Tok::Ident(word) if word == "asm" => {
                            let kind = self.assembly(line, ret)?;
                            self.trailer(self.last_line())?;
                            return Ok(Inst { dst, kind, line });
                        }
                        tok => return Err(Error::at(line, format!("a call of {}", Self::describe(&tok)))),
                    };
                    self.expect('(')?;
                    let mut args = Vec::new();
                    if !self.eat(')') {
                        loop {
                            if self.eat_word("metadata") {
                                // An argument of a debug intrinsic: no value of the program.
                                let mut depth = 0;
                                while depth > 0 || !matches!(self.peek(), Tok::Punct(',' | ')')) {
                                    match self.next() {
                                        Tok::Punct('(') => depth += 1,
                                        Tok::Punct(')') => depth -= 1,
                                        Tok::Eof => return self.err("a call with no end"),
                                        _ => {}
                                    }
                                }
                            } else {
                                let ty = self.ty()?;
                                let attrs = self.attrs()?;
                                let value = self.value(&ty)?;
                                args.push((ty, value, attrs));
                            }
                            if !self.eat(',') {
                                self.expect(')')?;
                                break;
                            }
                        }
                    }
                    InstKind::Call { ret, ret_attrs, callee, args, variadic }
                }
                "extractvalue" => {
                    let (ty, agg) = self.typed_value()?;
                    InstKind::Extract { ty, agg, path: self.path()? }
                }
                "insertvalue" => {
                    let (ty, agg) = self.typed_value()?;
                    self.expect(',')?;
                    let (part, value) = self.typed_value()?;
                    InstKind::Insert { ty, agg, part, value, path: self.path()? }
                }
                _ => return Err(Error::at(line, format!("the instruction `{op}`"))),
            }
        };
        self.trailer(self.last_line())?;
        Ok(Inst { dst, kind, line })
    }

    /// An inline assembly after its `asm`: the words that say how it is run, the text, the
    /// constraints and the operands.
    fn assembly(&mut self, line: u32, ret: Type) -> Res<InstKind> {
        while let Some(word) = self.word() {
            match word {
                "sideeffect" | "alignstack" | "unwind" => {
                    self.next();
                }
                _ => return Err(Error::at(line, format!("inline assembly with `{word}`"))),
            }
        }
        let (Tok::Str(text), Tok::Punct(','), Tok::Str(constraints)) = (self.next(), self.next(), self.next()) else {
            return Err(Error::at(line, "inline assembly with no text or no constraints"));
        };
        self.expect('(')?;
        let mut args = Vec::new();
        if !self.eat(')') {
            loop {
                let ty = self.ty()?;
                self.attrs()?;
                let value = self.value(&ty)?;
                args.push((ty, value));
                if !self.eat(',') {
                    self.expect(')')?;
                    break;
                }
            }
        }
        let text = String::from_utf8_lossy(&text).into_owned();
        Ok(InstKind::Asm { ret, text, constraints: String::from_utf8_lossy(&constraints).into_owned(), args })
    }

    fn function(&mut self) -> Res<()> {
        let line = self.line();
        let mut global = true;
        loop {
            match self.word() {
                Some("internal" | "private") => global = false,
                Some(word) if LINKAGE_WORDS.contains(&word) => {}
                Some(word) if word == "cc" || (word.ends_with("cc") && !is_type_word(word)) => {
                    return self.err(format!("the calling convention `{word}`"));
                }
                _ => break,
            }
            self.next();
        }
        let ret_attrs = self.attrs()?;
        let ret = self.ty()?;
        let Tok::Global(name) = self.next() else {
            self.at -= 1;
            return self.unexpected("the function's name");
        };
        self.names = Names::default();
        self.expect('(')?;
        let (mut params, mut varargs, mut unnamed) = (Vec::new(), false, 0u32);
        if !self.eat(')') {
            loop {
                if *self.peek() == Tok::Ellipsis {
                    self.next();
                    varargs = true;
                } else {
                    let ty = self.ty()?;
                    let attrs = self.attrs()?;
                    let local = if let Tok::Local(name) = self.peek() {
                        // A parameter the printer numbered counts as one with no name.
                        unnamed += u32::from(name.bytes().all(|b| b.is_ascii_digit()));
                        let id = self.names.local(&name.clone());
                        self.next();
                        id
                    } else {
                        unnamed += 1;
                        self.names.local(&(unnamed - 1).to_string())
                    };
                    params.push(Param { ty, local, attrs });
                }
                if !self.eat(',') {
                    self.expect(')')?;
                    break;
                }
            }
        }
        while !self.is_punct('{') {
            match self.next() {
                Tok::Ident(word) if matches!(word.as_str(), "personality" | "gc" | "prefix" | "prologue" | "section") => {
                    return Err(Error::at(line, format!("a function with `{word}`")));
                }
                Tok::Punct('(') => self.skip_group('(', ')')?,
                Tok::Eof => return self.err("a function with no body"),
                _ => {}
            }
        }
        self.next();
        let mut blocks: Vec<Block> = Vec::new();
        while !self.eat('}') {
            if let Tok::Label(label) = self.peek().clone() {
                let id = self.names.label(&label);
                if self.names.blocks[id as usize].is_some() {
                    return self.err(format!("the block {label} is defined twice"));
                }
                self.names.blocks[id as usize] = Some(blocks.len() as u32);
                blocks.push(Block { insts: Vec::new() });
                self.next();
                continue;
            }
            if *self.peek() == Tok::Eof {
                return self.err("a function with no end");
            }
            if blocks.is_empty() {
                // A first block with no label has the number after the unnamed parameters.
                let id = self.names.label(&unnamed.to_string());
                self.names.blocks[id as usize] = Some(0);
                blocks.push(Block { insts: Vec::new() });
            }
            let inst = self.instruction()?;
            blocks.last_mut().expect("a block was just made").insts.push(inst);
        }
        // The labels, numbered as they were met, become the numbers of their blocks.
        let names = std::mem::take(&mut self.names);
        let block_of = |label: &mut u32, at: u32| -> Res<()> {
            if let Some(block) = names.blocks[*label as usize] {
                *label = block;
                Ok(())
            } else {
                let name = names.labels.iter().find(|&(_, &id)| id == *label).map_or("", |(name, _)| name.as_str());
                Err(Error::at(at, format!("the block %{name} is not defined")))
            }
        };
        for block in &mut blocks {
            for inst in &mut block.insts {
                let at = inst.line;
                match &mut inst.kind {
                    InstKind::Br(target) => block_of(target, at)?,
                    InstKind::CondBr { then, otherwise, .. } => {
                        block_of(then, at)?;
                        block_of(otherwise, at)?;
                    }
                    InstKind::Switch { default, cases, .. } => {
                        block_of(default, at)?;
                        for (_, target) in cases {
                            block_of(target, at)?;
                        }
                    }
                    InstKind::Phi { incoming, .. } => {
                        for (_, from) in incoming {
                            block_of(from, at)?;
                        }
                    }
                    _ => {}
                }
            }
        }
        for (n, block) in blocks.iter().enumerate() {
            let ends = block.insts.last().is_some_and(|inst| {
                matches!(
                    inst.kind,
                    InstKind::Br(_) | InstKind::CondBr { .. } | InstKind::Switch { .. } | InstKind::Ret(_) | InstKind::Unreachable
                )
            });
            if !ends {
                return Err(Error::at(line, format!("the block {n} of @{name} does not end in a terminator")));
            }
        }
        let mut locals = vec![String::new(); names.locals.len()];
        for (name, &id) in &names.locals {
            locals[id as usize].clone_from(name);
        }
        let volatile = std::mem::take(&mut self.volatile);
        self.module.functions.push(Function { name, global, ret, ret_attrs, params, varargs, volatile, blocks, locals, line });
        Ok(())
    }

    fn global(&mut self, name: String) -> Res<()> {
        let line = self.last_line();
        self.expect('=')?;
        let (mut global, mut declared) = (true, false);
        let constant = loop {
            let Tok::Ident(word) = self.next() else {
                self.at -= 1;
                return self.unexpected("`global` or `constant`");
            };
            match word.as_str() {
                "global" => break false,
                "constant" => break true,
                "internal" | "private" => global = false,
                "external" | "extern_weak" => declared = true,
                "appending" => {
                    // The lists `llvm.used` and the like: nothing the program reads.
                    if name == "llvm.global_ctors" || name == "llvm.global_dtors" {
                        return Err(Error::at(line, format!("@{name}: constructors run before `main` are the program's to call")));
                    }
                    self.skip_line(line);
                    return Ok(());
                }
                "alias" | "ifunc" | "thread_local" | "addrspace" | "externally_initialized" => {
                    return Err(Error::at(line, format!("a global with `{word}`")));
                }
                word if LINKAGE_WORDS.contains(&word) => {}
                _ => return Err(Error::at(line, format!("a global with `{word}`"))),
            }
        };
        let ty = self.ty()?;
        if declared {
            self.skip_line(line);
            return Ok(());
        }
        let init = self.constant(&ty)?;
        let align = self.align()?;
        if self.is_punct(',') && matches!(&self.toks[self.at + 1].0, Tok::Ident(word) if word == "section" || word == "comdat") {
            return self.err("a global with a section or a comdat of its own");
        }
        self.trailer(self.last_line())?;
        self.module.globals.push(Global { name, global, constant, ty, init, align, line });
        Ok(())
    }

    fn layout(&mut self, text: &str) -> Res<()> {
        let mut layout = Layout { big_endian: false, i64_align: 4, f64_align: 8, ptr_bytes: 8 };
        // A layout that says nothing of pointers has them of 64 bits.
        let mut pointer = Some(64);
        for part in text.split('-') {
            let mut fields = part.split(':');
            let head = fields.next().unwrap_or("");
            let bits = |field: Option<&str>| field.and_then(|f| f.parse::<u64>().ok());
            match head {
                "e" => layout.big_endian = false,
                "E" => layout.big_endian = true,
                "p" | "p0" => pointer = bits(fields.next()),
                "i64" => layout.i64_align = bits(fields.next()).unwrap_or(32) / 8,
                "f64" => layout.f64_align = bits(fields.next()).unwrap_or(64) / 8,
                _ => {}
            }
        }
        // Whether the pointers are the processor's is for the one who knows the processor.
        match pointer {
            Some(32) => layout.ptr_bytes = 4,
            Some(64) => layout.ptr_bytes = 8,
            _ => return self.err("a data layout whose pointers are not of 32 bits or of 64"),
        }
        self.module.layout = layout;
        self.module.layout_given = true;
        self.module.layout_line = self.last_line();
        Ok(())
    }

    fn top(&mut self) -> Res<()> {
        loop {
            let line = self.line();
            match self.next() {
                Tok::Eof => return Ok(()),
                Tok::Ident(word) => match word.as_str() {
                    "target" => {
                        let what = self.next();
                        self.expect('=')?;
                        let Tok::Str(text) = self.next() else { return Err(Error::at(line, "a `target` line with no string")) };
                        if what == Tok::Ident("datalayout".to_owned()) {
                            self.layout(&String::from_utf8_lossy(&text)).map_err(|error| Error::at(line, error.message))?;
                        }
                    }
                    "source_filename" | "declare" | "uselistorder" | "uselistorder_bb" => self.skip_line(line),
                    "attributes" => {
                        while !self.eat('}') {
                            if self.next() == Tok::Eof {
                                return self.err("attributes with no end");
                            }
                        }
                    }
                    "define" => self.function()?,
                    "module" => return Err(Error::at(line, "module-level assembly")),
                    // `$name = comdat any`.
                    _ if word.starts_with('$') => self.skip_line(line),
                    _ => return Err(Error::at(line, format!("`{word}` at the top of a module"))),
                },
                Tok::Local(name) => {
                    self.expect('=')?;
                    self.expect_word("type")?;
                    let body = if self.eat_word("opaque") { None } else { Some(self.ty()?) };
                    self.module.types.insert(name, body);
                }
                Tok::Global(name) => self.global(name)?,
                tok => return Err(Error::at(line, format!("{} at the top of a module", Self::describe(&tok)))),
            }
        }
    }
}

/// Reads a module. What the reader does not take is refused with its line.
pub fn parse(source: &str) -> Result<Module, Error> {
    let module = Module {
        layout: Layout { big_endian: false, i64_align: 4, f64_align: 4, ptr_bytes: 4 },
        layout_given: false,
        layout_line: 0,
        types: HashMap::new(),
        globals: Vec::new(),
        functions: Vec::new(),
    };
    let mut parser = Parser { toks: lex(source)?, at: 0, module, names: Names::default(), volatile: false };
    parser.top()?;
    Ok(parser.module)
}
