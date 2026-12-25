//! What somebody knows of a program and the program does not say: the structures its memory holds,
//! the names of its variables, what its functions take, and which source each belongs to.
//!
//! A line each, `#` for a remark:
//!
//! ```text
//! enum EvStatus 0x1000 DISABLED 0x2000 ENABLED
//! struct Event event 28            the name of a variable that points to one, and the size
//!   4 u32:EvStatus status
//!   16 u32 (*)(void) handler
//!   20 u32[2] spare
//! global 0xa0000120 Event* events
//! function OpenEvent u32 (u32 class, u32 spec, u32 mode, u32 handler)
//! source event.c 0x80001b44 0x80001f87
//! ```

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context as _, Result, bail};

#[derive(Debug, Clone)]
pub(crate) struct Field {
    pub at: u32,
    /// Without the enumeration and the array.
    pub ty: String,
    pub of: Option<String>,
    pub count: Option<u32>,
    pub name: String,
}

#[derive(Debug, Clone)]
pub(crate) struct Structure {
    pub name: String,
    pub variable: String,
    pub size: u32,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone)]
pub(crate) struct Signature {
    pub ret: String,
    /// The type, its enumeration and the name of each.
    pub params: Vec<(String, Option<String>, String)>,
}

#[derive(Debug, Clone)]
pub(crate) struct Source {
    pub name: String,
    pub first: u32,
    pub last: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Known {
    pub enums: BTreeMap<String, Vec<(u32, String)>>,
    pub structures: Vec<Structure>,
    pub globals: BTreeMap<u32, Field>,
    pub functions: HashMap<String, Signature>,
    pub renamed: HashMap<String, String>,
    pub sources: Vec<Source>,
}

pub(crate) fn number(text: &str) -> Result<u32> {
    let parsed = match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => text.parse(),
    };
    parsed.with_context(|| format!("{text} is no number"))
}

/// Whether a type is a pointer to a structure: which.
pub(crate) fn pointed(ty: &str) -> Option<&str> {
    ty.strip_suffix('*').map(str::trim_end).filter(|t| !t.ends_with(['*', ')']))
}

pub(crate) fn size(ty: &str) -> u32 {
    match ty {
        "u8" | "s8" => 1,
        "u16" | "s16" => 2,
        _ => 4,
    }
}

/// `type[:enumeration][\[count\]] name`, the type of a pointer to a function having spaces.
fn field(at: u32, text: &str) -> Result<Field> {
    let (ty, name) = text.trim().rsplit_once(' ').with_context(|| format!("no name in {text}"))?;
    let (ty, count) = match ty.trim().strip_suffix(']').and_then(|t| t.rsplit_once('[')) {
        Some((ty, count)) => (ty, Some(number(count)?)),
        None => (ty.trim(), None),
    };
    let (ty, of) = match ty.split_once(':') {
        Some((ty, of)) => (ty, Some(of.to_owned())),
        None => (ty, None),
    };
    // The stars stand together: `DCB **`.
    let bare = ty.trim_end_matches(['*', ' ']);
    let stars = ty.matches('*').count();
    let ty = if ty.ends_with('*') { format!("{bare} {}", "*".repeat(stars)) } else { ty.to_owned() };
    Ok(Field { at, ty, of, count, name: name.to_owned() })
}

impl Known {
    pub(crate) fn read(text: &str) -> Result<Self> {
        let mut out = Self::default();
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim_end();
            if !line.is_empty() {
                out.line(line).with_context(|| format!("line {} of what is known: {line}", n + 1))?;
            }
        }
        Ok(out)
    }

    fn line(&mut self, line: &str) -> Result<()> {
        if line.starts_with(' ') {
            let (at, rest) = line.trim().split_once(' ').context("a field is an offset, a type and a name")?;
            let field = field(number(at)?, rest)?;
            self.structures.last_mut().context("a field of no structure")?.fields.push(field);
            return Ok(());
        }
        let (kind, rest) = line.split_once(' ').context("nothing after the first word")?;
        let words: Vec<&str> = rest.split_whitespace().collect();
        match (kind, &words[..]) {
            ("enum", [name, values @ ..]) => {
                let values =
                    values.as_chunks::<2>().0.iter().map(|[n, name]| Ok((number(n)?, (*name).to_owned()))).collect::<Result<_>>()?;
                self.enums.insert((*name).to_owned(), values);
            }
            ("struct", [name, variable, size]) => self.structures.push(Structure {
                name: (*name).to_owned(),
                variable: (*variable).to_owned(),
                size: number(size)?,
                fields: vec![],
            }),
            ("global", [at, ..]) => {
                let at_value = number(at)?;
                self.globals.insert(at_value, field(at_value, &rest.trim()[at.len()..])?);
            }
            ("rename", [from, to]) => {
                self.renamed.insert((*from).to_owned(), (*to).to_owned());
            }
            ("source", [name, first, last]) => {
                self.sources.push(Source { name: (*name).to_owned(), first: number(first)?, last: number(last)? });
            }
            ("function", [name, ..]) => {
                let rest = rest.trim()[name.len()..].trim();
                let open = rest.find('(').context("no parameters")?;
                let inner = rest[open + 1..].strip_suffix(')').context("parameters without an end")?;
                let params = inner.split(',').map(str::trim).filter(|p| !p.is_empty() && *p != "void");
                let params = params.map(|p| field(0, p).map(|f| (f.ty, f.of, f.name))).collect::<Result<_>>()?;
                let ret = field(0, &format!("{} x", rest[..open].trim()))?.ty;
                self.functions.insert((*name).to_owned(), Signature { ret, params });
            }
            _ => bail!("it is no enum, struct, global, function, rename or source"),
        }
        Ok(())
    }

    pub(crate) fn structure(&self, name: &str) -> Option<&Structure> {
        self.structures.iter().find(|s| s.name == name)
    }

    /// The field of a structure at an offset, of a size; with the element's number in an array.
    pub(crate) fn field(&self, structure: &str, at: u32, wide: u32) -> Option<(&Field, Option<u32>)> {
        let fields = &self.structure(structure)?.fields;
        fields.iter().find_map(|f| {
            let one = size(&f.ty);
            match f.count {
                None => (f.at == at && one == wide).then_some((f, None)),
                Some(count) => {
                    let n = at.checked_sub(f.at)?;
                    (one == wide && n % one == 0 && n / one < count).then_some((f, Some(n / one)))
                }
            }
        })
    }

    pub(crate) fn value(&self, of: &str, value: u32) -> Option<&str> {
        self.enums.get(of)?.iter().find(|(n, _)| *n == value).map(|(_, name)| name.as_str())
    }

    /// The header the sources need for all of it.
    pub(crate) fn header(&self) -> String {
        use super::syntax::declared;
        use std::fmt::Write as _;
        let mut out = String::new();
        for (name, values) in &self.enums {
            let _ = writeln!(out, "/* {name} */");
            for (value, name) in values {
                let _ = writeln!(out, "#define {name} {value:#x}u");
            }
            out.push('\n');
        }
        for s in &self.structures {
            let _ = writeln!(out, "typedef volatile struct {0} {0};", s.name);
        }
        for s in &self.structures {
            let _ = writeln!(out, "\nstruct {} {{", s.name);
            let mut at = 0;
            for f in &s.fields {
                if f.at > at {
                    let _ = writeln!(out, "    u8 unknown_{at:02x}[{}];", f.at - at);
                }
                let array = f.count.map_or_else(String::new, |n| format!("[{n}]"));
                let of = f.of.as_ref().map_or_else(String::new, |of| format!(" {of}"));
                let _ = writeln!(out, "    {}{array}; /* +{:#04x}{of} */", declared(&f.ty, &f.name), f.at);
                at = f.at + size(&f.ty) * f.count.unwrap_or(1);
            }
            if s.size > at {
                let _ = writeln!(out, "    u8 unknown_{at:02x}[{}];", s.size - at);
            }
            let _ = writeln!(out, "}};\n_Static_assert(sizeof(struct {}) == {}, \"\");", s.name, s.size);
        }
        out.push('\n');
        for (at, f) in &self.globals {
            let is_structure = self.structure(&f.ty).is_some();
            let text = match (f.count, is_structure) {
                (Some(_), true) => format!("(({} *){at:#x}u)", f.ty),
                (Some(_), false) => format!("((volatile {} *){at:#x}u)", f.ty),
                (None, true) => format!("(*({} *){at:#x}u)", f.ty),
                (None, false) => format!("(*({}){at:#x}u)", declared(&f.ty, "").trim_end().replace("(*)", "(*volatile *)") + star(&f.ty)),
            };
            let _ = writeln!(out, "#define {} {text}", f.name);
        }
        out
    }
}

/// What makes `ty` the type of a pointer to a changing one.
fn star(ty: &str) -> &'static str {
    if ty.contains("(*)") {
        ""
    } else if ty.ends_with('*') {
        " volatile *"
    } else {
        " volatile *"
    }
}
