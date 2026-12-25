//! What the known structures make of a function: which variables point to one, and with that the
//! fields its loads and stores are of.

use std::collections::{HashMap, HashSet};

use super::known::{Known, pointed, size};
use super::passes::{Uses, blocks, each, every, memory, own, statements};
use super::syntax::{Expr, Function, Stmt};

type Types = HashMap<String, String>;

pub(crate) struct Program<'a> {
    known: &'a Known,
    /// What each function gives and takes, from what is known or its own head.
    functions: HashMap<String, (String, Vec<String>)>,
    image: Option<&'a [u8]>,
    /// The function at an address.
    starts: HashMap<u32, String>,
}

fn num(n: u32) -> Expr {
    Expr::Num(n.into(), "u".to_owned())
}

impl<'a> Program<'a> {
    pub(crate) fn new<'f>(known: &'a Known, functions: impl Iterator<Item = (u32, &'f Function)>, image: Option<&'a [u8]>) -> Self {
        let mut starts = HashMap::new();
        let mut all: HashMap<_, _> = functions
            .map(|(at, f)| {
                starts.insert(at, f.name.clone());
                f
            })
            .map(|f| (f.name.clone(), (f.ret.clone(), f.params.iter().map(|p| p.ty.clone()).collect::<Vec<_>>())))
            .collect();
        for (name, s) in &known.functions {
            if let Some((ret, params)) = all.get_mut(name)
                && params.len() == s.params.len()
            {
                if *ret != "void" {
                    ret.clone_from(&s.ret);
                }
                *params = s.params.iter().map(|(ty, ..)| ty.clone()).collect();
            }
        }
        Self { known, functions: all, image, starts }
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.functions.contains_key(name)
    }

    /// The type of each variable, as it is declared.
    pub(crate) fn types(&self, f: &mut Function) -> Types {
        let mut out: Types = f.params.iter().map(|p| (p.name.clone(), p.ty.clone())).collect();
        statements(&mut f.body, &mut |stmt| {
            if let Stmt::Declare(ty, names) = stmt {
                out.extend(names.iter().map(|d| (d.name.clone(), if d.array.is_some() { format!("{ty} *") } else { ty.clone() })));
            }
        });
        out
    }

    fn global(&self, at: u64) -> Option<&super::known::Field> {
        self.known.globals.get(&u32::try_from(at).ok()?)
    }

    /// The type of a value, where it is known.
    pub(crate) fn of(&self, types: &Types, e: &Expr) -> Option<String> {
        match e {
            Expr::Name(n) => types.get(n).cloned().or_else(|| {
                let g = self.known.globals.values().find(|g| g.name == *n)?;
                Some(if g.count.is_some() { format!("{} *", g.ty) } else { g.ty.clone() })
            }),
            Expr::Num(_, suffix) => suffix.starts_with('u').then(|| "u32".to_owned()),
            Expr::Cast(ty, _) => Some(ty.clone()),
            Expr::Call(f, _) => match memory(e) {
                Some((4, at)) => Some(self.pointer(types, at).and_then(|p| p.loaded).unwrap_or_else(|| "u32".to_owned())),
                Some((2, _)) => Some("u16".to_owned()),
                Some(_) => Some("u8".to_owned()),
                None => match &**f {
                    Expr::Name(n) => self.functions.get(n).map(|(ret, _)| ret.clone()).or_else(|| Some("u32".to_owned())),
                    Expr::Cast(ty, _) => ty.split(" (*)").next().map(str::to_owned),
                    Expr::Member(..) => self.of(types, f).and_then(|ty| ty.split(" (*)").next().map(str::to_owned)),
                    _ => None,
                },
            },
            Expr::Member(of, name, _) => {
                let ty = self.of(types, of)?;
                let s = self.known.structure(pointed(&ty).unwrap_or(&ty))?;
                let f = s.fields.iter().find(|f| f.name == *name)?;
                Some(if f.count.is_some() { format!("{} *", f.ty) } else { f.ty.clone() })
            }
            // A word of the frame is one, whatever it holds.
            Expr::Index(..) if frame_word(e).is_some() => Some("u32".to_owned()),
            Expr::Index(of, _) => pointed(&self.of(types, of)?).map(str::to_owned),
            Expr::Unary("-" | "~" | "+", a) | Expr::Post(_, a) => self.of(types, a).filter(|t| t == "u32"),
            Expr::Unary("&", a) => Some(format!("{} *", self.of(types, a)?)),
            Expr::Binary("<<" | ">>" | "=" | "+=" | "-=" | "|=" | "&=" | "^=", a, _) => self.of(types, a).filter(|t| t.len() != 2),
            Expr::Binary("," | "&&" | "||" | "==" | "!=" | "<" | ">" | "<=" | ">=", ..) => Some("s32".to_owned()),
            Expr::Binary(sign, a, b) => {
                let (a, b) = (self.of(types, a), self.of(types, b));
                let pointer = |t: &Option<String>| t.as_ref().is_some_and(|t| t.ends_with('*'));
                match (pointer(&a), pointer(&b)) {
                    (true, false) if matches!(*sign, "+" | "-") => a,
                    (false, true) if *sign == "+" => b,
                    _ => [&a, &b].into_iter().any(|t| t.as_deref() == Some("u32")).then(|| "u32".to_owned()),
                }
            }
            Expr::Choice(_, a, b) => self.of(types, a).filter(|t| self.of(types, b).as_ref() == Some(t)),
            _ => None,
        }
    }

    /// Takes an address apart: a pointer to a structure, elements of it, and a field.
    fn pointer(&self, types: &Types, at: &Expr) -> Option<Place> {
        if let Expr::Num(n, _) = at {
            let g = self.global(*n)?;
            return Some(Place { base: Expr::Name(g.name.clone()), structure: String::new(), offset: 0, loaded: Some(g.ty.clone()) });
        }
        let (base, offset) = match at {
            Expr::Binary("+", base, by) => match **by {
                Expr::Num(n, _) if n < 0x1_0000 => (&**base, n as u32),
                _ => (at, 0),
            },
            _ => (at, 0),
        };
        let ty = self.source(types, base)?;
        let structure = pointed(&ty)?.to_owned();
        self.known.structure(&structure)?;
        let loaded = self.known.field(&structure, offset, 4).map(|(f, _)| f.ty.clone());
        Some(Place { base: base.clone(), structure, offset, loaded })
    }

    /// The type of a value of the emitter's own text, where a pointer still counts in bytes.
    fn source(&self, types: &Types, e: &Expr) -> Option<String> {
        let known = |ty: String| pointed(&ty).and_then(|s| self.known.structure(s)).is_some().then_some(ty);
        match e {
            Expr::Binary("+" | "-", a, b) => {
                let (ty, by) = match self.source(types, a) {
                    Some(ty) => (ty, &**b),
                    None => (self.source(types, b)?, &**a),
                };
                let size = self.known.structure(pointed(&ty)?)?.size;
                self.elements(by, size).map(|_| ty)
            }
            Expr::Num(n, _) => {
                let g = self.global(*n)?;
                known(format!("{} *", g.ty))
            }
            Expr::Index(..) => known(types.get(&frame_word(e)?)?.clone()),
            Expr::Name(_) | Expr::Call(..) => known(self.of(types, e)?),
            Expr::Cast(ty, inner) if ty == "u32" => self.source(types, inner),
            Expr::Choice(_, a, b) => self.source(types, a).filter(|t| self.source(types, b).as_ref() == Some(t)),
            _ => None,
        }
    }

    /// How many of `size` bytes a count of bytes is.
    fn elements(&self, by: &Expr, size: u32) -> Option<Expr> {
        match by {
            Expr::Num(n, _) if *n > 0 && n % u64::from(size) == 0 => Some(num((n / u64::from(size)) as u32)),
            Expr::Binary("*", a, b) => match (&**a, &**b) {
                (n, Expr::Num(by, _)) | (Expr::Num(by, _), n) if *by == u64::from(size) => Some(n.clone()),
                _ => None,
            },
            Expr::Binary("<<", a, b) => match **b {
                Expr::Num(by, _) if by < 32 && 1u64 << by == u64::from(size) => Some((**a).clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Gives the variables that point to a structure their type, and the loads and stores through
    /// them the names of its fields.
    pub(crate) fn apply(&self, f: &mut Function) {
        if let Some((ret, params)) = self.functions.get(&f.name) {
            f.ret.clone_from(ret);
            for (p, ty) in f.params.iter_mut().zip(params) {
                p.ty.clone_from(ty);
            }
        }
        frame(f);
        let mut types = self.types(f);
        let params: HashSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
        // Everything each variable is given.
        let mut given: HashMap<String, Vec<Expr>> = HashMap::new();
        statements(&mut f.body, &mut |stmt| {
            if let Stmt::Declare(_, names) = stmt {
                for d in names {
                    given.entry(d.name.clone()).or_default().extend(d.init.clone());
                }
            }
        });
        every(&mut f.body, &mut |e| {
            if let Expr::Binary(sign, to, value) = e
                && let Expr::Name(n) = &**to
            {
                match *sign {
                    "=" => given.entry(n.clone()).or_default().push((**value).clone()),
                    s if s.ends_with('=') && !matches!(s, "==" | "!=" | "<=" | ">=") => {
                        given.entry(n.clone()).or_default().push(Expr::Text(String::new()));
                    }
                    _ => {}
                }
            }
        });
        // The words of the frame are variables too, and what a function is given the place of one for.
        every(&mut f.body, &mut |e| match e {
            Expr::Binary("=", to, value) => {
                if let Some(word) = frame_word(to) {
                    given.entry(word).or_default().push((**value).clone());
                }
            }
            Expr::Call(callee, args) => {
                let Expr::Name(callee) = &**callee else { return };
                let Some((_, takes)) = self.functions.get(callee) else { return };
                for (n, arg) in args.iter().enumerate() {
                    let Expr::Cast(_, place) = arg else { continue };
                    let word = match &**place {
                        Expr::Unary("&", word) => frame_word(word),
                        Expr::Name(n) if n == "frame" => Some("frame[0]".to_owned()),
                        _ => None,
                    };
                    let Some(word) = word else { continue };
                    let ty = takes.get(n).and_then(|t| t.strip_suffix(" **")).map(|t| format!("{t} *"));
                    let value = ty.map_or_else(|| Expr::Text(String::new()), |ty| Expr::Name(format!("the {ty}")));
                    given.entry(word).or_default().push(value);
                }
            }
            _ => {}
        });
        for word in given.keys().filter(|w| w.starts_with("frame[")) {
            types.insert(word.clone(), "u32".to_owned());
        }
        for s in &self.known.structures {
            types.insert(format!("the {} *", s.name), format!("{} *", s.name));
        }
        loop {
            let mut found = Vec::new();
            for (name, values) in &given {
                if params.contains(name) || types.get(name).is_none_or(|t| t != "u32") {
                    continue;
                }
                // One that is added to itself is what it began as.
                let nothing = |e: &Expr| matches!(e, Expr::Num(0, _)) || matches!(e, Expr::Name(n) if n == name);
                let mut kinds = values.iter().filter(|e| !nothing(e)).map(|e| match e {
                    Expr::Binary("+" | "-", a, by) if matches!(&**a, Expr::Name(n) if n == name) => Err(by),
                    e => Ok(self.source(&types, e)),
                });
                let first = values.iter().filter(|e| !nothing(e)).find_map(|e| self.source(&types, e));
                let Some(ty) = first else { continue };
                let size = pointed(&ty).and_then(|s| self.known.structure(s)).map_or(0, |s| s.size);
                let same = kinds.all(|kind| match kind {
                    Ok(kind) => kind.as_ref() == Some(&ty),
                    Err(by) => size != 0 && self.elements(by, size).is_some(),
                });
                if same {
                    found.push((name.clone(), ty));
                }
            }
            // A loop's variable and the one that has its next value have each other's type.
            if found.is_empty() {
                break;
            }
            types.extend(found);
        }
        statements(&mut f.body, &mut |stmt| {
            if let Stmt::Declare(_, names) = stmt {
                debug_assert!(!names.is_empty());
            }
        });
        retype(&mut f.body, &types);
        let ret = f.ret.clone();
        self.block(&mut f.body, &types, &ret);
    }

    fn block(&self, body: &mut [Stmt], types: &Types, ret: &str) {
        for stmt in body {
            match stmt {
                Stmt::Declare(ty, names) => {
                    for d in names {
                        if let Some(init) = &mut d.init {
                            *init = self.fit(types, self.rewrite(types, init), ty);
                        }
                    }
                }
                Stmt::Return(Some(e)) => *e = self.fit(types, self.rewrite(types, e), ret),
                _ => own(stmt, &mut |e| *e = self.rewrite(types, e)),
            }
            for inner in blocks(stmt) {
                self.block(inner, types, ret);
            }
        }
    }

    /// A value as one of another type is given it.
    fn fit(&self, types: &Types, e: Expr, ty: &str) -> Expr {
        let is = self.of(types, &e);
        let pointer = |t: &str| t.ends_with('*') || t.contains("(*)");
        match is {
            Some(is) if is == ty => e,
            Some(is) if pointer(&is) && !pointer(ty) => Expr::Cast("u32".to_owned(), e.into()),
            _ if pointer(ty) && !matches!(e, Expr::Num(0, _)) => Expr::Cast(ty.to_owned(), e.into()),
            _ => e,
        }
    }

    /// A value that is counted with: no pointer.
    fn word(&self, types: &Types, e: Expr) -> Expr {
        self.fit(types, e, "u32")
    }

    fn table(&self, types: &Types, wide: u32, at: &Expr) -> Option<Expr> {
        let Expr::Binary("+", a, b) = at else { return None };
        for (base, by) in [(a, b), (b, a)] {
            if let Expr::Num(n, _) = **base
                && let Some(g) = self.global(n).filter(|g| g.count.is_some() && size(&g.ty) == wide)
                && self.known.structure(&g.ty).is_none()
            {
                let n = if wide == 1 { Some((**by).clone()) } else { self.elements(by, wide) }?;
                return Some(Expr::Index(Expr::Name(g.name.clone()).into(), self.word(types, n).into()));
            }
        }
        None
    }

    fn place(&self, types: &Types, wide: u32, at: &Expr) -> Option<Expr> {
        if let Expr::Num(n, _) = at {
            // The variable it is in: an element of it, or a field, or both.
            let n = u32::try_from(*n).ok()?;
            let (at, g) = self.known.globals.range(..=n).next_back()?;
            let structure = self.known.structure(&g.ty);
            let one = structure.map_or_else(|| size(&g.ty), |s| s.size);
            let (element, inside) = ((n - at) / one, (n - at) % one);
            if element >= g.count.unwrap_or(1) {
                return None;
            }
            let name = Expr::Name(g.name.clone());
            let of = if g.count.is_some() { Expr::Index(name.into(), num(element).into()) } else { name };
            let Some(s) = structure else {
                return (one == wide && inside == 0).then_some(of);
            };
            let (field, k) = self.known.field(&s.name, inside, wide)?;
            let member = Expr::Member(of.into(), field.name.clone(), false);
            return Some(match k {
                Some(k) => Expr::Index(member.into(), num(k).into()),
                None => member,
            });
        }
        // An element of an array of numbers.
        if let Expr::Binary("+", a, b) = at {
            for (base, by) in [(a, b), (b, a)] {
                if let Expr::Num(n, _) = **base
                    && let Some(g) = self.global(n).filter(|g| g.count.is_some() && size(&g.ty) == wide)
                    && self.known.structure(&g.ty).is_none()
                {
                    let n = if wide == 1 { Some((**by).clone()) } else { self.elements(by, wide) }?;
                    return Some(Expr::Index(Expr::Name(g.name.clone()).into(), self.word(types, self.rewrite(types, &n)).into()));
                }
            }
        }
        let place = self.pointer(types, at)?;
        let (field, element) = self.known.field(&place.structure, place.offset, wide)?;
        let base = self.fit(types, self.rewrite(types, &place.base), &format!("{} *", place.structure));
        let member = Expr::Member(base.into(), field.name.clone(), true);
        Some(match element {
            Some(n) => Expr::Index(member.into(), num(n).into()),
            None => member,
        })
    }

    fn rewrite(&self, types: &Types, e: &Expr) -> Expr {
        let again = |e: &Expr| self.rewrite(types, e);
        if let Some((wide, at)) = memory(e) {
            if let Some(place) = self.place(types, wide, at) {
                return place;
            }
            let Expr::Call(f, _) = e else { unreachable!("memory is a call") };
            return Expr::Call(f.clone(), vec![self.word(types, again(at))]);
        }
        match e {
            Expr::Name(_) | Expr::Num(..) | Expr::Text(_) => e.clone(),
            Expr::Binary("=", a, b) => {
                let to = again(a);
                let ty = self.of(types, &to).unwrap_or_else(|| "u32".to_owned());
                let value = self.value(types, &to, again(b));
                Expr::Binary("=", to.into(), self.fit(types, value, &ty).into())
            }
            Expr::Binary(sign @ ("+" | "-"), a, b) if self.source(types, e).is_some() => {
                let (base, by) = if self.source(types, a).is_some() { (a, b) } else { (b, a) };
                let ty = self.source(types, base).unwrap_or_default();
                let size = pointed(&ty).and_then(|s| self.known.structure(s)).map_or(1, |s| s.size);
                let by = self.elements(by, size).unwrap_or_else(|| (**by).clone());
                let base = self.fit(types, self.base(types, base), &ty);
                Expr::Binary(sign, base.into(), self.word(types, again(&by)).into())
            }
            Expr::Binary(sign @ ("==" | "!=" | "<" | ">" | "<=" | ">="), a, b) => {
                let (mut a, mut b) = (again(a), again(b));
                (a, b) = (self.value(types, &b, a.clone()), self.value(types, &a, b));
                let (x, y) = (self.of(types, &a), self.of(types, &b));
                let null = |e: &Expr| matches!(e, Expr::Num(0, _));
                if x != y && !null(&a) && !null(&b) {
                    (a, b) = (self.word(types, a), self.word(types, b));
                }
                Expr::Binary(sign, a.into(), b.into())
            }
            Expr::Binary(sign, a, b) if matches!(*sign, "&&" | "||" | ",") => Expr::Binary(sign, again(a).into(), again(b).into()),
            Expr::Binary(sign, a, b) => Expr::Binary(sign, self.word(types, again(a)).into(), self.word(types, again(b)).into()),
            Expr::Unary(sign @ ("!" | "&" | "*"), a) => Expr::Unary(sign, again(a).into()),
            Expr::Unary(sign, a) => Expr::Unary(sign, self.word(types, again(a)).into()),
            Expr::Post(sign, a) => Expr::Post(sign, again(a).into()),
            Expr::Index(a, b) => Expr::Index(again(a).into(), again(b).into()),
            Expr::Member(a, n, arrow) => Expr::Member(again(a).into(), n.clone(), *arrow),
            Expr::Choice(c, a, b) => Expr::Choice(again(c).into(), again(a).into(), again(b).into()),
            Expr::Cast(ty, a) => {
                let a = again(a);
                if ty == "u32" && self.of(types, &a).as_deref() == Some("u32") { a } else { Expr::Cast(ty.clone(), a.into()) }
            }
            Expr::Call(f, args) => {
                let mut callee = again(f);
                // A field that is a pointer to a function is called as it is.
                let mut takes = None;
                if let Expr::Cast(_, inner) = &callee
                    && let Some(ty) = self.of(types, inner).filter(|t| t.contains("(*)"))
                    && let Some(params) = ty.split_once("(*)(").and_then(|(_, p)| p.strip_suffix(')'))
                    && params.split(", ").filter(|p| *p != "void" && !p.is_empty()).count() == args.len()
                {
                    takes = Some(params.split(", ").map(str::to_owned).collect::<Vec<_>>());
                    callee = (**inner).clone();
                } else if let Expr::Name(n) = &callee {
                    takes = self.functions.get(n).map(|(_, params)| params.clone());
                }
                let of = match &callee {
                    Expr::Name(n) => self.known.functions.get(n),
                    _ => None,
                };
                let args = args.iter().enumerate().map(|(n, a)| {
                    let mut a = again(a);
                    if let (Expr::Num(value, _), Some((_, Some(of), _))) = (&a, of.and_then(|s| s.params.get(n)))
                        && let Some(name) = self.known.value(of, *value as u32)
                    {
                        a = Expr::Name(name.to_owned());
                    }
                    let a = self.text(a);
                    self.fit(types, a, takes.as_ref().and_then(|t| t.get(n)).map_or("u32", String::as_str))
                });
                let args = args.collect();
                Expr::Call(callee.into(), args)
            }
        }
    }

    /// The pointer an address counts from.
    fn base(&self, types: &Types, e: &Expr) -> Expr {
        match e {
            Expr::Num(n, _) => match self.global(*n) {
                Some(g) if g.count.is_some() => Expr::Name(g.name.clone()),
                Some(g) => Expr::Unary("&", Expr::Name(g.name.clone()).into()),
                None => e.clone(),
            },
            Expr::Cast(ty, inner) if ty == "u32" => self.base(types, inner),
            _ => self.rewrite(types, e),
        }
    }

    /// The name of a number that goes into, or is compared with, a field of an enumeration.
    fn value(&self, types: &Types, with: &Expr, e: Expr) -> Expr {
        let Expr::Num(n, _) = e else { return e };
        let of = match with {
            Expr::Member(of, field, _) => self
                .of(types, of)
                .and_then(|ty| self.known.structure(pointed(&ty)?).cloned())
                .and_then(|s| s.fields.iter().find(|f| f.name == *field).and_then(|f| f.of.clone())),
            Expr::Name(name) => self.known.globals.values().find(|g| g.name == *name).and_then(|g| g.of.clone()),
            _ => None,
        };
        of.and_then(|of| self.known.value(&of, n as u32)).map_or(e, |name| Expr::Name(name.to_owned()))
    }

    /// The numbers that stand for something: what a field of an enumeration is compared with, the
    /// size of a structure.
    pub(crate) fn constants(&self, f: &mut Function) {
        let types = self.types(f);
        // A variable that has the value of a field stands for it.
        let mut fields: HashMap<String, Expr> = HashMap::new();
        statements(&mut f.body, &mut |stmt| {
            let Stmt::Declare(_, names) = stmt else { return };
            for d in names {
                if let Some(e @ (Expr::Member(..) | Expr::Name(_))) = &d.init {
                    fields.insert(d.name.clone(), e.clone());
                }
            }
        });
        let one = |e: &Expr, with: &Expr| {
            let with = if let Expr::Name(n) = with { fields.get(n).unwrap_or(with) } else { with };
            self.value(&types, with, e.clone())
        };
        every(&mut f.body, &mut |e| {
            // How many elements lie between two pointers.
            if let Expr::Binary("/", a, b) = &mut *e
                && let (Expr::Cast(_, a), Expr::Cast(_, b)) = (&**a, &mut **b)
                && let Expr::Binary("-", p, _) = &**a
                && let Expr::Cast(_, p) = &**p
                && let Some(s) = self.of(&types, p).and_then(|t| self.known.structure(pointed(&t)?))
                && matches!(**b, Expr::Num(n, _) if n == u64::from(s.size))
            {
                **b = Expr::Text(format!("sizeof({})", s.name));
                return;
            }
            // An element of a table of numbers whose address only now stands in the load.
            if let Some((wide, at)) = memory(e)
                && let Expr::Binary("+", ..) = at
                && let Some(Expr::Index(of, by)) = self.table(&types, wide, at)
            {
                *e = Expr::Index(of, by);
                return;
            }
            if let Expr::Cast(ty, inner) = &*e {
                // What is of the type already.
                if self.of(&types, inner).as_ref() == Some(ty) {
                    *e = (**inner).clone();
                    return;
                }
                // The address of a structure that has a name.
                if let Expr::Num(n, _) = **inner
                    && let Some(to) = pointed(ty)
                    && let Some((at, g)) = u32::try_from(n).ok().and_then(|n| self.known.globals.range(..=n).next_back())
                    && g.ty == to
                    && let Some(s) = self.known.structure(to)
                    && (n as u32 - at) % s.size == 0
                    && (n as u32 - at) / s.size < g.count.unwrap_or(1)
                {
                    let name = Expr::Name(g.name.clone());
                    *e = match (g.count, (n as u32 - at) / s.size) {
                        (Some(_), 0) => name,
                        (Some(_), k) => Expr::Binary("+", name.into(), num(k).into()),
                        (None, _) => Expr::Unary("&", name.into()),
                    };
                    return;
                }
            }
            if let Expr::Index(_, by) = &mut *e
                && let Expr::Cast(u, inner) = &**by
                && u == "u32"
                && self.of(&types, inner).is_some_and(|t| t == "u8" || t == "u16")
            {
                **by = (**inner).clone();
                return;
            }
            // A byte needs no cast where a number of any size would do.
            let small = |e: &Expr| match e {
                Expr::Cast(u, inner) if u == "u32" && self.of(&types, inner).is_some_and(|t| t == "u8" || t == "u16") => {
                    Some((**inner).clone())
                }
                _ => None,
            };
            if let Expr::Binary(sign, a, b) = &mut *e {
                if matches!(*sign, "==" | "!=" | "<" | ">" | "<=" | ">=" | "&") && matches!(&**b, Expr::Num(n, _) if *n < 0x8000_0000) {
                    if let Some(new) = small(a) {
                        **a = new;
                    }
                }
                if *sign == "=" {
                    let to = self.of(&types, a).unwrap_or_default();
                    if let Expr::Cast(ty, value) = &**b
                        && narrow(ty, &to)
                    {
                        **b = (**value).clone();
                    }
                    if to == "u32"
                        && let Some(new) = small(b)
                    {
                        **b = new;
                    }
                }
            }
            // A pointer to a function that is known to be one, and what it takes.
            if let Expr::Call(callee, args) = &mut *e {
                let mut takes = None;
                if let Expr::Cast(to, inner) = &**callee
                    && to.contains("(*)")
                {
                    let inner = if let Expr::Cast(u, i) = &**inner
                        && u == "u32"
                    {
                        i
                    } else {
                        inner
                    };
                    if let Some(ty) = self.of(&types, inner).filter(|t| t.contains("(*)"))
                        && let Some(params) = ty.split_once("(*)(").and_then(|(_, p)| p.strip_suffix(')'))
                        && params.split(", ").filter(|p| *p != "void").count() == args.len()
                    {
                        takes = Some(params.split(", ").map(str::to_owned).collect::<Vec<_>>());
                        *callee = inner.clone();
                    }
                }
                for (arg, ty) in args.iter_mut().zip(takes.iter().flatten()) {
                    if !ty.ends_with('*') {
                        continue;
                    }
                    *arg = match &*arg {
                        Expr::Cast(u, p) if u == "u32" && self.of(&types, p).as_ref() == Some(ty) => (**p).clone(),
                        other => Expr::Cast(ty.clone(), other.clone().into()),
                    };
                }
                return;
            }
            let Expr::Binary(sign, a, b) = e else { return };
            match *sign {
                "==" | "!=" | "=" => {
                    let (x, y) = (one(a, b), one(b, a));
                    if *sign != "=" {
                        **a = x;
                    }
                    **b = y;
                    let constant = |e: &Expr| matches!(e, Expr::Name(n) if self.known.enums.values().flatten().any(|(_, v)| v == n));
                    if *sign != "=" && constant(a) && !constant(b) {
                        std::mem::swap(a, b);
                    }
                }
                "+" => {
                    let size = self.of(&types, a).and_then(|t| self.known.structure(pointed(&t)?).map(|s| (s.size, s.name.clone())));
                    if let (Some((size, name)), Expr::Binary("/", _, by)) = (size, &mut **b)
                        && matches!(**by, Expr::Num(n, _) if n == u64::from(size))
                    {
                        **by = Expr::Text(format!("sizeof({name})"));
                    }
                }
                _ => {}
            }
        });
    }

    /// An address of a text, with the text.
    fn text(&self, e: Expr) -> Expr {
        let Expr::Num(n, _) = e else { return e };
        let (Some(image), at) = (self.image, n as usize) else { return e };
        // The kernel is at its addresses without the first bit too.
        let start = u32::try_from(n).ok().filter(|n| *n >= 0x500);
        if let Some(name) = start.and_then(|n| self.starts.get(&n).or_else(|| self.starts.get(&(n | 0x8000_0000)).filter(|_| n < 0x1_0000)))
        {
            return Expr::Text(format!("{n:#x} /* {name} */"));
        }
        let from = match at & 0x1fff_ffff {
            low @ 0x500..0x1_0000 if at < 0x1_0000 || at >= 0x8000_0000 => low - 0x500 + 0x1_0000,
            low @ 0x3_0000..0x7_0000 if at >= 0x8000_0000 => low - 0x3_0000 + 0x1_8000,
            low @ 0x1fc0_0000..0x1fc8_0000 if at >= 0x8000_0000 => low - 0x1fc0_0000,
            _ => return e,
        };
        let Some(bytes) = image.get(from..) else { return e };
        let end = bytes.iter().take(120).position(|&b| !(b' '..=b'~').contains(&b) && !matches!(b, b'\n' | b'\t' | b'\r'));
        match end {
            Some(end) if end >= 3 && bytes[end] == 0 && (from == 0 || !(b' '..=b'~').contains(&image[from - 1])) => {
                let text = String::from_utf8_lossy(&bytes[..end]).escape_debug().to_string().replace("*/", "* /").replace("\\'", "'");
                Expr::Text(format!("{n:#x} /* \"{text}\" */"))
            }
            _ => e,
        }
    }

    /// Names the variables after what they hold.
    pub(crate) fn name(&self, f: &mut Function) {
        let types = self.types(f);
        let uses = Uses::of(&mut f.body);
        let mut taken: HashSet<String> = uses.reads.keys().chain(uses.writes.keys()).cloned().collect();
        let mut new: HashMap<String, String> = HashMap::new();
        if let Some(s) = self.known.functions.get(&f.name).filter(|s| s.params.len() == f.params.len()) {
            for (p, (_, _, name)) in f.params.iter().zip(&s.params) {
                // A variable that has the name already gives it up.
                if taken.contains(name) && p.name != *name && !f.params.iter().any(|q| q.name == *name) {
                    let other = (2..).map(|n| format!("{name}_{n}")).find(|n| !taken.contains(n)).unwrap_or_default();
                    taken.insert(other.clone());
                    new.insert(name.clone(), other);
                }
                taken.insert(name.clone());
                new.insert(p.name.clone(), name.clone());
            }
        }
        let mut wants: Vec<(String, String)> = Vec::new();
        let made = |name: &str| {
            let stem = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
            matches!(stem, "ld" | "got" | "sum" | "quotient" | "logic" | "shift" | "a" | "v" | "t" | "s" | "k" | "at" | "word")
                || name.ends_with("_next")
        };
        let mut want = |name: &str, value: Option<&Expr>| {
            if !made(name) || new.contains_key(name) || wants.iter().any(|(n, _)| n == name) {
                return;
            }
            let structure = types.get(name).and_then(|ty| pointed(ty)).and_then(|s| self.known.structure(s));
            let short = match (structure, value) {
                (Some(_), Some(Expr::Binary("+", _, by)))
                    if super::passes::has(by, &|e| matches!(e, Expr::Text(t) if t.starts_with("sizeof"))) =>
                {
                    "end".to_owned()
                }
                (Some(s), Some(Expr::Name(g)))
                    if *g == format!("{}s", s.variable)
                        && self.known.globals.values().any(|k| k.name == *g && k.count.is_none())
                        && uses.writes.get(name).copied().unwrap_or(0) == 0 =>
                {
                    "table".to_owned()
                }
                (Some(s), _) => s.variable.clone(),
                (None, Some(Expr::Member(_, field, _))) => field.clone(),
                (None, Some(Expr::Name(g))) if self.known.globals.values().any(|k| k.name == *g) => format!("the_{g}"),
                (None, Some(e @ Expr::Call(..))) if memory(e).is_none() => "result".to_owned(),
                _ => return,
            };
            wants.push((name.to_owned(), short));
        };
        statements(&mut f.body, &mut |stmt| match stmt {
            Stmt::Declare(_, names) => names.iter().for_each(|d| want(&d.name, d.init.as_ref())),
            Stmt::Expr(Expr::Binary("=", to, value)) => {
                if let Expr::Name(n) = &**to {
                    want(n, Some(value));
                }
            }
            _ => {}
        });
        for (name, short) in wants {
            let mut own = short.clone();
            let mut n = 2;
            while taken.contains(&own) || self.has(&own) || self.known.globals.values().any(|g| g.name == own) {
                own = format!("{short}_{n}");
                n += 1;
            }
            taken.insert(own.clone());
            new.insert(name, own);
        }
        for p in &mut f.params {
            if let Some(name) = new.get(&p.name) {
                p.name.clone_from(name);
            }
        }
        let rename = |e: &mut Expr| {
            if let Expr::Name(n) = e
                && let Some(name) = new.get(n)
            {
                n.clone_from(name);
            }
        };
        every(&mut f.body, &mut |e| rename(e));
        statements(&mut f.body, &mut |stmt| {
            if let Stmt::Declare(_, names) = stmt {
                for d in names {
                    if let Some(name) = new.get(&d.name) {
                        d.name.clone_from(name);
                    }
                }
            }
        });
    }
}

/// The name of a word of the frame, as a variable.
fn frame_word(e: &Expr) -> Option<String> {
    let Expr::Index(of, n) = e else { return None };
    match (&**of, &**n) {
        (Expr::Name(of), Expr::Num(n, _)) if of == "frame" => Some(format!("frame[{n}]")),
        _ => None,
    }
}

/// Whether a value fits what it goes to without saying so.
fn narrow(ty: &str, to: &str) -> bool {
    ty == to && matches!(ty, "u8" | "u16")
}

struct Place {
    base: Expr,
    structure: String,
    offset: u32,
    /// The type of the word there.
    loaded: Option<String>,
}

/// Declarations with the types found: those of one type stand together.
fn retype(body: &mut Vec<Stmt>, types: &Types) {
    let mut n = 0;
    while n < body.len() {
        if let Stmt::Declare(ty, names) = &mut body[n]
            && ty == "u32"
        {
            let mut others: Vec<(String, Vec<_>)> = Vec::new();
            names.retain(|d| match types.get(&d.name) {
                Some(other) if other != ty && d.array.is_none() => {
                    match others.iter_mut().find(|(t, _)| t == other) {
                        Some((_, list)) => list.push(d.clone()),
                        None => others.push((other.clone(), vec![d.clone()])),
                    }
                    false
                }
                _ => true,
            });
            let empty = names.is_empty();
            let count = others.len();
            let at = n + usize::from(!empty);
            if empty {
                body.remove(n);
            }
            for (k, (ty, names)) in others.into_iter().enumerate() {
                body.insert(at + k, Stmt::Declare(ty, names));
            }
            n += count + usize::from(!empty);
            continue;
        }
        for inner in blocks(&mut body[n]) {
            retype(inner, types);
        }
        n += 1;
    }
}

/// The function's own memory as an array of words, if it is only that.
fn frame(f: &mut Function) {
    let mut bytes = None;
    for stmt in &f.body {
        if let Stmt::Declare(_, names) = stmt
            && let [d] = &names[..]
            && d.name == "frame_mem"
        {
            bytes = d.array.as_ref().and_then(|a| a[1..].split(']').next().and_then(|n| n.parse::<u64>().ok()));
        }
    }
    let Some(bytes) = bytes.filter(|n| n % 4 == 0) else { return };
    let offset = |e: &Expr| match e {
        Expr::Name(n) if n == "frame" => Some(0),
        Expr::Binary("+", a, b) => match (&**a, &**b) {
            (Expr::Name(n), Expr::Num(by, _)) if n == "frame" => Some(*by),
            _ => None,
        },
        _ => None,
    };
    // Every use is a word of it, or the address of one.
    let (mut fits, mut seen, mut all) = (true, 0, 0);
    every(&mut f.body, &mut |e| {
        if matches!(e, Expr::Name(n) if n == "frame") {
            all += 1;
        }
        if let Some((wide, at)) = memory(e)
            && let Some(at) = offset(at)
        {
            fits &= wide == 4 && at % 4 == 0 && at < bytes;
            seen += 1;
        }
        if let Expr::Cast(ty, inner) = e
            && let Some(at) = offset(inner)
        {
            fits &= ty == "u32" && at % 4 == 0;
            seen += 1;
        }
    });
    if !fits || seen != all {
        return;
    }
    f.body.retain_mut(|stmt| match stmt {
        Stmt::Declare(ty, names) if names.len() == 1 && names[0].name == "frame_mem" => {
            *ty = "volatile u32".to_owned();
            names[0].name = "frame".to_owned();
            names[0].array = Some(format!("[{}]", bytes / 4));
            true
        }
        Stmt::Declare(_, names) => !(names.len() == 1 && names[0].name == "frame" && names[0].array.is_none()),
        _ => true,
    });
    let word = |at: u64| Expr::Index(Expr::Name("frame".to_owned()).into(), Expr::Num(at / 4, String::new()).into());
    super::passes::all(&mut f.body, &mut |whole| {
        each(whole, &mut |e| {
            let new = match e {
                Expr::Cast(_, inner) => offset(inner).map(|at| {
                    let place = if at == 0 { Expr::Name("frame".to_owned()) } else { Expr::Unary("&", word(at).into()) };
                    Expr::Cast("u32".to_owned(), place.into())
                }),
                _ => memory(e).and_then(|(_, at)| offset(at)).map(word),
            };
            if let Some(new) = new {
                *e = new;
            }
        });
    });
}
