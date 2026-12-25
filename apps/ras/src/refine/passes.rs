//! What is done to a function without knowing anything of the program.

use std::collections::{HashMap, HashSet};

use super::syntax::{Declared, Expr, Function, Stmt, print};
use super::typed::Program;

/// Every expression of a statement that is its own, not one of the statements in it.
pub(crate) fn own(stmt: &mut Stmt, f: &mut impl FnMut(&mut Expr)) {
    match stmt {
        Stmt::Declare(_, names) => names.iter_mut().filter_map(|d| d.init.as_mut()).for_each(f),
        Stmt::Expr(e)
        | Stmt::If(e, ..)
        | Stmt::Do(_, e)
        | Stmt::While(e, _)
        | Stmt::Switch(e, _)
        | Stmt::Case(e)
        | Stmt::Return(Some(e)) => f(e),
        Stmt::For(a, b, c, _) => [a, b, c].into_iter().flatten().for_each(f),
        _ => {}
    }
}

/// The blocks in a statement.
pub(crate) fn blocks(stmt: &mut Stmt) -> Vec<&mut Vec<Stmt>> {
    match stmt {
        Stmt::If(_, yes, no) => vec![yes, no],
        Stmt::Do(body, _) | Stmt::While(_, body) | Stmt::For(_, _, _, body) | Stmt::Switch(_, body) | Stmt::Block(body) => vec![body],
        _ => vec![],
    }
}

/// Every whole expression of a block and of those in it.
pub(crate) fn all(body: &mut [Stmt], f: &mut impl FnMut(&mut Expr)) {
    for stmt in body {
        own(stmt, f);
        for inner in blocks(stmt) {
            all(inner, f);
        }
    }
}

fn parts(e: &mut Expr) -> Vec<&mut Expr> {
    match e {
        Expr::Name(_) | Expr::Num(..) | Expr::Text(_) => vec![],
        Expr::Unary(_, a) | Expr::Post(_, a) | Expr::Member(a, ..) | Expr::Cast(_, a) => vec![a],
        Expr::Binary(_, a, b) | Expr::Index(a, b) => vec![a, b],
        Expr::Choice(a, b, c) => vec![a, b, c],
        Expr::Call(a, args) => std::iter::once(&mut **a).chain(args).collect(),
    }
}

/// Every part of an expression, the smallest first.
pub(crate) fn each(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    for part in parts(e) {
        each(part, f);
    }
    f(e);
}

pub(crate) fn every(body: &mut [Stmt], f: &mut dyn FnMut(&mut Expr)) {
    all(body, &mut |e| each(e, f));
}

pub(crate) fn has(e: &Expr, f: &dyn Fn(&Expr) -> bool) -> bool {
    any(e, &mut |e| f(e))
}

fn any(e: &Expr, f: &mut dyn FnMut(&Expr) -> bool) -> bool {
    f(e) || match e {
        Expr::Name(_) | Expr::Num(..) | Expr::Text(_) => false,
        Expr::Unary(_, a) | Expr::Post(_, a) | Expr::Member(a, ..) | Expr::Cast(_, a) => any(a, f),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => any(a, f) || any(b, f),
        Expr::Choice(a, b, c) => any(a, f) || any(b, f) || any(c, f),
        Expr::Call(a, args) => any(a, f) || args.iter().any(|a| any(a, f)),
    }
}

/// Whether a call is one of memory: `U32(at)`.
pub(crate) fn memory(e: &Expr) -> Option<(u32, &Expr)> {
    let Expr::Call(f, args) = e else { return None };
    let (Expr::Name(name), [at]) = (&**f, &args[..]) else { return None };
    Some((
        match name.as_str() {
            "U8" => 1,
            "U16" => 2,
            "U32" => 4,
            _ => return None,
        },
        at,
    ))
}

/// Whether a cast makes it a word.
fn word_of(e: &Expr) -> bool {
    matches!(e, Expr::Cast(ty, _) if ty == "u32")
}

fn assigns(sign: &str) -> bool {
    sign.ends_with('=') && !matches!(sign, "==" | "!=" | "<=" | ">=")
}

pub(crate) fn zero(e: &Expr) -> bool {
    matches!(e, Expr::Num(0, _))
}

/// The way it is written.
pub(crate) fn clean(f: &mut Function) {
    // An enumeration only names the numbers of its own switch.
    let mut cases: HashMap<String, u64> = HashMap::new();
    enumerations(&mut f.body, &mut cases);
    every(&mut f.body, &mut |e| {
        let new = match e {
            Expr::Name(n) => cases.get(n).map(|&n| Expr::Num(n, "u".to_owned())),
            Expr::Cast(ty, inner) if ty.starts_with("enum ") => Some((**inner).clone()),
            Expr::Cast(ty, inner) if ty.contains("(*)") => match &**inner {
                Expr::Cast(byte, value) if byte == "u8 *" => Some(Expr::Cast(ty.clone(), value.clone())),
                _ => None,
            },
            // A negative number is written as one; an address is what is added.
            Expr::Binary(sign @ ("+" | "-"), a, b) => {
                let (add, value) = match &**b {
                    Expr::Num(n, _) if *n > 0x6000_0000 => (*sign == "-", (1u64 << 32) - n),
                    Expr::Cast(u, inner) if u == "u32" && *sign == "+" => match &**inner {
                        Expr::Unary("-", n) => match **n {
                            Expr::Num(n, _) if n < 0x6000_0000 => (false, n),
                            _ => return,
                        },
                        _ => return,
                    },
                    _ => return,
                };
                Some(Expr::Binary(if add { "+" } else { "-" }, a.clone(), Expr::Num(value & 0xffff_ffff, "u".to_owned()).into()))
            }
            _ => None,
        };
        if let Some(new) = new {
            *e = new;
        }
    });
}

fn enumerations(body: &mut Vec<Stmt>, cases: &mut HashMap<String, u64>) {
    body.retain(|stmt| {
        let Stmt::Verbatim(text) = stmt else { return true };
        let Some((_, inner)) = text.split_once('{') else { return true };
        for one in inner.trim_end_matches(['}', ' ']).split(',') {
            if let Some((name, value)) = one.split_once('=')
                && let Ok(value) = value.trim().trim_end_matches('u').parse()
            {
                cases.insert(name.trim().to_owned(), value);
            }
        }
        false
    });
    for stmt in body {
        for inner in blocks(stmt) {
            enumerations(inner, cases);
        }
    }
}

/// What reads and what writes each name of a function.
#[derive(Default, Debug)]
pub(crate) struct Uses {
    pub reads: HashMap<String, usize>,
    pub writes: HashMap<String, usize>,
}

impl Uses {
    pub(crate) fn of(body: &mut [Stmt]) -> Self {
        let mut out = Self::default();
        fn count(e: &Expr, out: &mut Uses) {
            match e {
                Expr::Name(n) => *out.reads.entry(n.clone()).or_default() += 1,
                Expr::Binary(sign, a, b) if assigns(sign) => {
                    if let Expr::Name(n) = &**a {
                        *out.writes.entry(n.clone()).or_default() += 1;
                        if *sign != "=" {
                            *out.reads.entry(n.clone()).or_default() += 1;
                        }
                    } else {
                        count(a, out);
                    }
                    count(b, out);
                }
                Expr::Unary("++" | "--", a) | Expr::Post(_, a) if matches!(**a, Expr::Name(_)) => {
                    let Expr::Name(n) = &**a else { return };
                    *out.writes.entry(n.clone()).or_default() += 1;
                    *out.reads.entry(n.clone()).or_default() += 1;
                }
                Expr::Num(..) | Expr::Text(_) => {}
                Expr::Unary(_, a) | Expr::Post(_, a) | Expr::Member(a, ..) | Expr::Cast(_, a) => count(a, out),
                Expr::Binary(_, a, b) | Expr::Index(a, b) => {
                    count(a, out);
                    count(b, out);
                }
                Expr::Choice(a, b, c) => [a, b, c].into_iter().for_each(|e| count(e, out)),
                Expr::Call(a, args) => {
                    count(a, out);
                    args.iter().for_each(|e| count(e, out));
                }
            }
        }
        all(body, &mut |e| count(e, &mut out));
        out
    }

    fn total(&self, name: &str) -> usize {
        self.reads.get(name).copied().unwrap_or(0) + self.writes.get(name).copied().unwrap_or(0)
    }
}

/// Declares each variable where it gets its first value, if everything of it follows there.
pub(crate) fn place(f: &mut Function) {
    let mut waiting: HashMap<String, (String, Option<String>)> = HashMap::new();
    for stmt in &f.body {
        if let Stmt::Declare(ty, names) = stmt {
            for d in names.iter().filter(|d| d.init.is_none() && d.array.is_none()) {
                waiting.insert(d.name.clone(), (ty.clone(), None));
            }
        }
    }
    let uses = Uses::of(&mut f.body);
    let mut placed = HashSet::new();
    settle(&mut f.body, &waiting, &uses, &mut placed);
    for stmt in &mut f.body {
        if let Stmt::Declare(_, names) = stmt {
            names.retain(|d| d.init.is_some() || !placed.contains(&d.name) && (d.array.is_some() || uses.total(&d.name) > 0));
        }
    }
    f.body.retain(|stmt| !matches!(stmt, Stmt::Declare(_, names) if names.is_empty()));
}

fn settle(body: &mut [Stmt], waiting: &HashMap<String, (String, Option<String>)>, uses: &Uses, placed: &mut HashSet<String>) {
    // A label or a case may be come to from elsewhere.
    let entered = body.iter().any(|s| matches!(s, Stmt::Label(_) | Stmt::Case(_) | Stmt::Default));
    for n in 0..body.len() {
        if !entered
            && let Stmt::Expr(Expr::Binary("=", to, value)) = &body[n]
            && let Expr::Name(name) = &**to
            && let Some((ty, _)) = waiting.get(name)
            && !placed.contains(name)
            && !any(value, &mut |e| matches!(e, Expr::Name(n) if n == name))
            && Uses::of(&mut body[n..].to_vec()).total(name) == uses.total(name)
        {
            placed.insert(name.clone());
            let declared = Declared { name: name.clone(), array: None, init: Some((**value).clone()) };
            body[n] = Stmt::Declare(ty.clone(), vec![declared]);
        }
        for inner in blocks(&mut body[n]) {
            settle(inner, waiting, uses, placed);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// Only of values that do not change.
    None,
    /// It reads what may change.
    Reads,
    /// It calls something.
    Calls,
}

fn effect(e: &Expr, fixed: &HashSet<String>) -> Effect {
    let calls = any(e, &mut |e| matches!(e, Expr::Call(..)) && memory(e).is_none() || matches!(e, Expr::Binary(s, ..) if assigns(s)));
    if calls {
        return Effect::Calls;
    }
    let reads = any(e, &mut |e| match e {
        Expr::Call(..) | Expr::Member(..) | Expr::Index(..) | Expr::Unary("*", _) => true,
        Expr::Name(n) => !fixed.contains(n),
        _ => false,
    });
    if reads { Effect::Reads } else { Effect::None }
}

fn loads(e: &Expr) -> bool {
    any(e, &mut |e| matches!(e, Expr::Call(..) | Expr::Member(..) | Expr::Index(..) | Expr::Unary("*", _)))
}

/// Puts a value that is used once where it is used.
pub(crate) fn inline(f: &mut Function) {
    loop {
        let uses = Uses::of(&mut f.body);
        // Those that have one value from their declaration on.
        let mut fixed: HashSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
        declared_once(&mut f.body, &mut fixed);
        fixed.retain(|n| !uses.writes.contains_key(n));
        if !inline_one(&mut f.body, &uses, &fixed) {
            break;
        }
    }
}

fn declared_once(body: &mut [Stmt], out: &mut HashSet<String>) {
    for stmt in body {
        if let Stmt::Declare(_, names) = stmt {
            out.extend(names.iter().filter(|d| d.init.is_some()).map(|d| d.name.clone()));
        }
        for inner in blocks(stmt) {
            declared_once(inner, out);
        }
    }
}

fn inline_one(body: &mut Vec<Stmt>, uses: &Uses, fixed: &HashSet<String>) -> bool {
    let mut changed = false;
    for n in (0..body.len()).rev() {
        for inner in blocks(&mut body[n]) {
            changed |= inline_one(inner, uses, fixed);
        }
        let Stmt::Declare(ty, names) = &body[n] else { continue };
        let [Declared { name, array: None, init: Some(value) }] = &names[..] else { continue };
        if uses.reads.get(name) != Some(&1) || uses.writes.contains_key(name) || n + 1 >= body.len() {
            continue;
        }
        let whole = ty == "u32" || ty.ends_with('*');
        // A narrower variable cuts its value.
        let value = if whole || matches!(memory(value), Some((wide, _)) if wide < 4 && *ty == format!("u{}", 8 * wide)) {
            value.clone()
        } else {
            Expr::Cast(ty.clone(), value.clone().into())
        };
        if print(&value).len() > 70 {
            continue;
        }
        let kind = effect(&value, fixed);
        let name = name.clone();
        let reach = if kind == Effect::None { body.len() } else { n + 2 };
        let mut there = false;
        for stmt in &mut body[n + 1..reach] {
            if !matches!(stmt, Stmt::Do(..) | Stmt::While(..) | Stmt::For(_, _, _, _)) || kind == Effect::None {
                let mut fits = false;
                own(stmt, &mut |e| fits |= can_take(e, &name, kind, fixed));
                if fits {
                    own(stmt, &mut |e| {
                        each(e, &mut |e| {
                            if matches!(e, Expr::Name(n) if *n == name) {
                                *e = value.clone();
                            }
                        });
                    });
                    there = true;
                }
            }
            if there {
                break;
            }
        }
        if there {
            body.remove(n);
            // The names have moved: they are counted again.
            return true;
        }
    }
    changed
}

/// Whether the one use of a name in an expression may be the value itself.
fn can_take(e: &Expr, name: &str, kind: Effect, fixed: &HashSet<String>) -> bool {
    let is = |e: &Expr| any(e, &mut |e| matches!(e, Expr::Name(n) if n == name));
    if !is(e) || print(e).len() > 100 {
        return false;
    }
    if kind == Effect::None {
        return true;
    }
    // Everything beside the way down to the use comes before or after it: it has to be none of
    // what the value could change or be changed by.
    let mild = |other: &Expr| match effect(other, fixed) {
        Effect::Calls => false,
        // Which of two is read first is the compiler's choice then, and one may be a device's.
        Effect::Reads => kind == Effect::Reads && !loads(other),
        Effect::None => true,
    };
    match e {
        Expr::Name(_) => true,
        Expr::Num(..) | Expr::Text(_) => false,
        Expr::Unary(_, a) | Expr::Post(_, a) | Expr::Member(a, ..) | Expr::Cast(_, a) => can_take(a, name, kind, fixed),
        Expr::Binary("&&" | "||", a, _) => is(a) && can_take(a, name, kind, fixed),
        Expr::Choice(c, ..) => is(c) && can_take(c, name, kind, fixed),
        Expr::Binary(sign, a, b) if assigns(sign) => {
            // The place itself is only written after.
            let place_mild = |e: &Expr| match memory(e) {
                Some((_, at)) => mild(at),
                None => match e {
                    Expr::Member(of, ..) => mild(of),
                    _ => true,
                },
            };
            if is(b) { place_mild(a) && can_take(b, name, kind, fixed) } else { mild(b) && can_take(a, name, kind, fixed) }
        }
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            let (with, other) = if is(a) { (a, b) } else { (b, a) };
            mild(other) && can_take(with, name, kind, fixed)
        }
        Expr::Call(f, args) => {
            let mut others = args.iter().chain([&**f]).filter(|a| !is(a));
            others.all(|a| mild(a) || matches!(a, Expr::Name(_)))
                && args.iter().chain([&**f]).filter(|a| is(a)).all(|a| can_take(a, name, kind, fixed))
        }
    }
}

/// Numbers without the `u` where what stands beside them makes them unsigned anyway.
pub(crate) fn numbers(f: &mut Function, program: &Program<'_>) {
    let types = program.types(f);
    let word = |e: &Expr| program.of(&types, e).is_some_and(|ty| ty == "u32" || ty.ends_with('*'));
    let plain = |e: &mut Expr| {
        if let Expr::Num(_, suffix) = e {
            suffix.clear();
        }
        // All ones.
        if let Expr::Cast(ty, inner) = e
            && ty == "u32"
            && let Expr::Unary("-", n) = &mut **inner
            && let Expr::Num(value, suffix) = &mut **n
        {
            suffix.clear();
            *e = Expr::Unary("-", Expr::Num(*value, String::new()).into());
        }
    };
    every(&mut f.body, &mut |e| match e {
        Expr::Binary("<<" | ">>", _, b) => plain(b),
        Expr::Binary("&&" | "||" | ",", ..) => {}
        Expr::Binary(_, a, b) => {
            let number = |e: &Expr| matches!(e, Expr::Num(..) | Expr::Cast(_, _)) && !word_of(e);
            if word(a) && !matches!(**a, Expr::Num(..)) {
                plain(b);
            } else if word(b) && !number(b) && !matches!(**b, Expr::Num(..)) {
                plain(a);
            }
        }
        Expr::Call(_, args) => args.iter_mut().for_each(plain),
        Expr::Index(_, n) => plain(n),
        _ => {}
    });
    let whole = f.ret == "u32" || f.ret.ends_with('*');
    statements(&mut f.body, &mut |stmt| match stmt {
        Stmt::Return(Some(e)) if whole => plain(e),
        Stmt::Case(e) => plain(e),
        Stmt::Declare(ty, names) if !ty.starts_with("u64") && !ty.starts_with("s64") => {
            names.iter_mut().filter_map(|d| d.init.as_mut()).for_each(plain);
        }
        _ => {}
    });
}

pub(crate) fn statements(body: &mut [Stmt], f: &mut dyn FnMut(&mut Stmt)) {
    for stmt in body {
        f(stmt);
        for inner in blocks(stmt) {
            statements(inner, f);
        }
    }
}

fn not(e: &Expr) -> Expr {
    match e {
        Expr::Unary("!", a) => (**a).clone(),
        Expr::Binary("==", a, b) => Expr::Binary("!=", a.clone(), b.clone()),
        Expr::Binary("!=", a, b) => Expr::Binary("==", a.clone(), b.clone()),
        Expr::Binary("<", a, b) => Expr::Binary(">=", a.clone(), b.clone()),
        Expr::Binary(">=", a, b) => Expr::Binary("<", a.clone(), b.clone()),
        Expr::Binary(">", a, b) => Expr::Binary("<=", a.clone(), b.clone()),
        Expr::Binary("<=", a, b) => Expr::Binary(">", a.clone(), b.clone()),
        other => Expr::Binary("==", other.clone().into(), Expr::Num(0, String::new()).into()),
    }
}

/// A signed value over a power of two: the machine adds what makes the shift round to zero.
pub(crate) fn quotients(f: &mut Function) {
    let uses = Uses::of(&mut f.body);
    rounded(&mut f.body, &uses);
}

fn rounded(body: &mut Vec<Stmt>, uses: &Uses) {
    let mut n = 0;
    while n < body.len() {
        blocks(&mut body[n]).into_iter().for_each(|b| rounded(b, uses));
        n += 1;
    }
    let mut n = 0;
    while n + 2 < body.len() {
        let found = (|| {
            let Stmt::Declare(ty, names) = &body[n] else { return None };
            let [Declared { name, array: None, init: Some(value) }] = &names[..] else { return None };
            let Stmt::If(Expr::Binary("<", low, zeroed), yes, no) = &body[n + 1] else { return None };
            let [Stmt::Expr(Expr::Binary("=", to, up))] = &yes[..] else { return None };
            let Expr::Binary("+", from, add) = &**up else { return None };
            let Expr::Num(add, _) = **add else { return None };
            let fits = ty == "u32"
                && no.is_empty()
                && zero(zeroed)
                && matches!(&**low, Expr::Cast(s, x) if s == "s32" && **x == *value)
                && matches!(&**to, Expr::Name(x) if x == name)
                && **from == *value
                && (add + 1).is_power_of_two()
                && !loads(value)
                && uses.reads.get(name) == Some(&1)
                && uses.writes.get(name) == Some(&1);
            fits.then(|| (name.clone(), value.clone(), add + 1))
        })();
        let Some((name, value, by)) = found else {
            n += 1;
            continue;
        };
        let mut done = false;
        own(&mut body[n + 2], &mut |e| {
            each(e, &mut |e| {
                if let Expr::Binary(">>", x, bits) = e
                    && matches!(&**x, Expr::Cast(s, x) if s == "s32" && matches!(&**x, Expr::Name(n) if *n == name))
                    && matches!(**bits, Expr::Num(k, _) if k < 32 && 1 << k == by)
                {
                    *e = Expr::Binary("/", Expr::Cast("s32".to_owned(), value.clone().into()).into(), Expr::Num(by, String::new()).into());
                    done = true;
                }
            });
        });
        if done {
            body.drain(n..n + 2);
        }
        n += 1;
    }
}

/// Whether nothing follows a block's end.
fn ends(body: &[Stmt]) -> bool {
    match body.last() {
        Some(Stmt::Return(_) | Stmt::Goto(_) | Stmt::Break | Stmt::Continue) => true,
        Some(Stmt::If(_, yes, no)) => ends(yes) && ends(no),
        Some(Stmt::Block(inner)) => ends(inner),
        _ => false,
    }
}

fn weight(body: &[Stmt]) -> usize {
    let inner = |stmt: &Stmt| blocks(&mut stmt.clone()).iter().map(|b| weight(b)).sum::<usize>();
    body.iter().map(|stmt| 1 + inner(stmt)).sum()
}

/// The way through a function: what ends it early stands first, and a loop that is come to
/// through its own condition begins with it.
pub(crate) fn shape(f: &mut Function) {
    divisions(f);
    let uses = Uses::of(&mut f.body);
    let mut gone = HashSet::new();
    loops(&mut f.body, &uses, &mut gone);
    let params: HashSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
    let mut merged = HashMap::new();
    copies(&mut f.body, &params, &HashSet::new(), false, &mut merged);
    every(&mut f.body, &mut |e| {
        if let Expr::Name(n) = e
            && let Some(to) = merged.get(n)
        {
            n.clone_from(to);
        }
    });
    statements(&mut f.body, &mut |stmt| {
        if let Stmt::Declare(_, names) = stmt {
            names.retain(|d| !merged.contains_key(&d.name) && !gone.contains(&d.name));
        }
    });
    empty(&mut f.body);
    again(&mut f.body);
    guards(&mut f.body);
}

fn empty(body: &mut Vec<Stmt>) {
    body.retain(|stmt| !matches!(stmt, Stmt::Declare(_, names) if names.is_empty()));
    for stmt in body {
        blocks(stmt).into_iter().for_each(empty);
    }
}

fn bare(e: &Expr) -> &Expr {
    match e {
        Expr::Cast(ty, inner) if ty == "u32" || ty == "s32" => bare(inner),
        e => e,
    }
}

/// The division of the machine, which has a result for a divisor of zero, by its name.
fn divisions(f: &mut Function) {
    fn simple(e: &Expr) -> bool {
        !loads(e) && print(e).len() < 24
    }
    let mut asked = HashSet::new();
    every(&mut f.body, &mut |e| {
        let Expr::Choice(zero, _, value) = &*e else { return };
        let (Expr::Name(zero), Expr::Binary(sign @ ("/" | "%"), a, b)) = (&**zero, &**value) else { return };
        let Expr::Choice(guard, one, by) = bare(b) else { return };
        if !has(guard, &|e| matches!(e, Expr::Name(n) if n == zero)) || !matches!(**one, Expr::Num(1, _)) {
            return;
        }
        let signed = matches!(&**a, Expr::Cast(ty, _) if ty == "s32");
        let (a, by) = (bare(a), bare(by));
        if !simple(by) || (signed || *sign == "%") && !simple(a) {
            return;
        }
        let name = match (*sign, signed) {
            ("/", true) => "DIV",
            ("/", false) => "DIVU",
            (_, true) => "MOD",
            _ => "MODU",
        };
        asked.insert(zero.clone());
        *e = Expr::Call(Expr::Name(name.to_owned()).into(), vec![a.clone(), by.clone()]);
    });
    let uses = Uses::of(&mut f.body);
    asked.retain(|n| !uses.reads.contains_key(n));
    let idle = |body: &mut Vec<Stmt>| {
        body.retain_mut(|stmt| match stmt {
            Stmt::Declare(_, names) => {
                names.retain(|d| !asked.contains(&d.name));
                !names.is_empty()
            }
            Stmt::Expr(Expr::Binary("=", to, _)) => !matches!(&**to, Expr::Name(n) if asked.contains(n)),
            _ => true,
        });
    };
    fn down(body: &mut Vec<Stmt>, f: &dyn Fn(&mut Vec<Stmt>)) {
        f(body);
        for stmt in body {
            blocks(stmt).into_iter().for_each(|b| down(b, f));
        }
    }
    down(&mut f.body, &idle);
}

/// A value a loop's body ends with and only its condition reads goes there.
fn loops(body: &mut [Stmt], uses: &Uses, gone: &mut HashSet<String>) {
    for stmt in body {
        if let Stmt::Do(inner, cond) = stmt
            && let Some(Stmt::Expr(Expr::Binary("=", to, value))) = inner.last()
            && let Expr::Name(name) = &**to
            && uses.reads.get(name) == Some(&1)
            && uses.writes.get(name) == Some(&1)
            && can_take(cond, name, Effect::Calls, &HashSet::new())
            // What the body declares ends with it.
            && !inner.iter().any(|s| matches!(s, Stmt::Declare(_, names)
                if names.iter().any(|d| has(value, &|e| matches!(e, Expr::Name(n) if *n == d.name)))))
        {
            let (name, value) = (name.clone(), (**value).clone());
            each(cond, &mut |e| {
                if matches!(e, Expr::Name(n) if *n == name) {
                    *e = value.clone();
                }
            });
            inner.pop();
            gone.insert(name);
        }
        for inner in blocks(stmt) {
            loops(inner, uses, gone);
        }
    }
}

/// `if (c) do … while (c)` is `while (c) …`.
fn again(body: &mut [Stmt]) {
    for stmt in body {
        for inner in blocks(stmt) {
            again(inner);
        }
        if let Stmt::If(cond, yes, no) = stmt
            && no.is_empty()
            && let [Stmt::Do(inner, last)] = &mut yes[..]
            && last == cond
            && !has_continue(inner)
        {
            *stmt = Stmt::While(cond.clone(), std::mem::take(inner));
        }
    }
}

fn has_continue(body: &mut [Stmt]) -> bool {
    body.iter_mut().any(|stmt| matches!(stmt, Stmt::Continue) || blocks(stmt).into_iter().any(|b| has_continue(b)))
}

/// A variable that begins as a parameter nothing reads from there on is the parameter.
fn copies(body: &mut [Stmt], params: &HashSet<String>, later: &HashSet<String>, looped: bool, merged: &mut HashMap<String, String>) {
    let entered = body.iter().any(|s| matches!(s, Stmt::Label(_)));
    for n in 0..body.len() {
        let mut after: HashSet<String> = later.clone();
        after.extend(Uses::of(&mut body[n + 1..]).reads.into_keys());
        if let Stmt::Declare(ty, names) = &body[n]
            && ty == "u32"
            && !looped
            && !entered
            && let [Declared { name, array: None, init: Some(Expr::Name(from)) }] = &names[..]
            && params.contains(from)
            && !merged.values().any(|m| m == from)
        {
            let (name, from) = (name.clone(), from.clone());
            // The parameter may still be read where the variable has not changed.
            let mut changed = false;
            let mut fits = !later.contains(&from);
            for stmt in &mut body[n + 1..] {
                let whole = Uses::of(std::slice::from_mut(stmt));
                let mut leading = 0;
                if matches!(stmt, Stmt::If(..) | Stmt::Switch(..)) {
                    own(stmt, &mut |e| leading = Uses::of(&mut [Stmt::Expr(e.clone())]).reads.get(&from).copied().unwrap_or(0));
                }
                let reads = whole.reads.get(&from).copied().unwrap_or(0);
                fits &= !whole.writes.contains_key(&from);
                if changed {
                    fits &= reads == 0;
                } else if whole.writes.contains_key(&name) {
                    fits &= reads == leading;
                    changed = true;
                }
            }
            if fits && Uses::of(body).writes.get(&from).is_none() {
                merged.insert(name, from);
            }
        }
        let is_loop = matches!(body[n], Stmt::Do(..) | Stmt::While(..) | Stmt::For(..));
        for inner in blocks(&mut body[n]) {
            copies(inner, params, &after, looped || is_loop, merged);
        }
    }
}

fn guards(body: &mut Vec<Stmt>) {
    let mut n = 0;
    while n < body.len() {
        let rest = weight(&body[n + 1..]);
        let turn = match &body[n] {
            Stmt::If(_, yes, no) if no.is_empty() => {
                ends(yes) && ends(&body[n + 1..]) && rest < weight(yes) && rest <= 3
                    // A name declared there would be another's in the arm, and a label out of reach.
                    && !body[n + 1..].iter().any(|s| matches!(s, Stmt::Label(_) | Stmt::Case(_) | Stmt::Default))
            }
            // What follows an arm that ends needs no arm.
            Stmt::If(_, yes, no) if ends(yes) && !no.is_empty() => {
                let Stmt::If(_, _, no) = &mut body[n] else { unreachable!("it is an if") };
                let no = std::mem::take(no);
                body.splice(n + 1..n + 1, no);
                continue;
            }
            _ => false,
        };
        if turn {
            let tail: Vec<Stmt> = body.drain(n + 1..).collect();
            let Some(Stmt::If(cond, yes, _)) = body.pop() else { unreachable!("it is an if") };
            body.push(Stmt::If(not(&cond), tail, vec![]));
            body.extend(yes);
        }
        n += 1;
    }
    for stmt in body {
        blocks(stmt).into_iter().for_each(guards);
    }
}

/// What is left to do for the eye.
pub(crate) fn tidy(f: &mut Function) {
    fn number(e: &Expr) -> bool {
        matches!(e, Expr::Num(..)) || matches!(e, Expr::Unary("-", n) if matches!(**n, Expr::Num(..)))
    }
    every(&mut f.body, &mut |e| match e {
        // The number of a comparison stands second.
        Expr::Binary(sign @ ("==" | "!="), a, b) if number(a) && !number(b) => {
            *e = Expr::Binary(sign, b.clone(), a.clone());
        }
        // An element of a table.
        Expr::Member(of, name, true) => {
            if let Expr::Binary("+", base, by) = &**of
                && matches!(**base, Expr::Name(_))
            {
                *e = Expr::Member(Expr::Index(base.clone(), by.clone()).into(), name.clone(), false);
            }
        }
        Expr::Binary("=", a, b) => {
            // What is stored in a byte is one.
            if let Some((wide, _)) = memory(a)
                && let Expr::Cast(ty, value) = &**b
                && let Expr::Num(n, _) = **value
                && *ty == format!("u{}", 8 * wide)
                && n >> (8 * wide) == 0
            {
                **b = Expr::Num(n, String::new());
            }
            // Of memory too, where finding the place reads nothing.
            let place = match &**a {
                Expr::Name(_) => true,
                Expr::Member(of, ..) => !loads(of),
                Expr::Index(of, by) => !loads(of) && !loads(by),
                a => memory(a).is_some_and(|(_, at)| !loads(at)),
            };
            if let Expr::Binary(sign @ ("+" | "-" | "&" | "|" | "^" | "<<" | ">>"), first, second) = &**b
                && place
                && match (&**a, &**first) {
                    (a, first) if a == first => true,
                    (a, Expr::Cast(ty, first)) => ty == "u32" && a == &**first,
                    _ => false,
                }
            {
                let sign = match *sign {
                    "+" => "+=",
                    "-" => "-=",
                    "&" => "&=",
                    "|" => "|=",
                    "^" => "^=",
                    "<<" => "<<=",
                    _ => ">>=",
                };
                *e = Expr::Binary(sign, a.clone(), second.clone());
            }
        }
        _ => {}
    });
    // A step of one.
    statements(&mut f.body, &mut |stmt| {
        let step = |e: &mut Expr| {
            if let Expr::Binary(sign @ ("+=" | "-="), a, b) = e
                && matches!(**b, Expr::Num(1, _))
            {
                *e = Expr::Post(if *sign == "+=" { "++" } else { "--" }, a.clone());
            }
        };
        match stmt {
            Stmt::Expr(e) | Stmt::For(_, _, Some(e), _) => step(e),
            _ => {}
        }
    });
    every(&mut f.body, &mut |e| match e {
        // A mask is what it leaves out.
        Expr::Binary("&" | "&=", _, b) => {
            if let Expr::Unary("-", n) = &**b
                && let Expr::Num(n @ 1.., _) = **n
            {
                **b = Expr::Unary("~", Expr::Num(n - 1, String::new()).into());
            }
        }
        Expr::Binary("^", a, b) if matches!(&**b, Expr::Unary("-", n) if matches!(**n, Expr::Num(1, _))) => {
            *e = Expr::Unary("~", a.clone());
        }
        _ => {}
    });
    arms(&mut f.body);
    let params: HashSet<String> = Uses::of(&mut f.body).reads.into_keys().collect();
    for p in &mut f.params {
        p.unused = p.unused || !params.contains(&p.name);
    }
}

/// Both conditions, as one row.
fn and(a: Expr, b: Expr) -> Expr {
    match b {
        Expr::Binary("&&", first, second) => Expr::Binary("&&", and(a, *first).into(), second),
        b => Expr::Binary("&&", a.into(), b.into()),
    }
}

fn arms(body: &mut Vec<Stmt>) {
    for stmt in body.iter_mut() {
        if let Stmt::If(cond, yes, no) = stmt {
            if yes.is_empty() && !no.is_empty() {
                *cond = not(cond);
                std::mem::swap(yes, no);
            }
            if let Expr::Binary("!=", a, b) = cond
                && zero(b)
            {
                *cond = (**a).clone();
            }
        }
        for inner in blocks(stmt) {
            arms(inner);
        }
        // One condition in another is both.
        while let Stmt::If(cond, yes, no) = stmt
            && no.is_empty()
            && let [Stmt::If(_, _, others)] = &yes[..]
            && others.is_empty()
        {
            let Some(Stmt::If(second, inner, _)) = yes.pop() else { break };
            *cond = and(cond.clone(), second);
            *yes = inner;
        }
    }
    body.retain(|s| match s {
        Stmt::Block(inner) => !inner.is_empty(),
        Stmt::If(cond, yes, no) => !yes.is_empty() || !no.is_empty() || loads(cond),
        _ => true,
    });
}
