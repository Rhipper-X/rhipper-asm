//! What the names of a program's objects stand for, and what of the objects the program reaches.

use std::collections::{HashMap, HashSet};

use super::object::{COMMON, Class, ELSEWHERE, GLOBAL, LOCAL, NUMBER, Object, Rela, SHF_RETAIN, WEAK};
use super::{R_NONE, WIDE};
use crate::{Duplicate, Error, Result};

/// A list whose bounds the linker gives names to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Edge {
    StartsBegin,
    StartsEnd,
    EndsBegin,
    EndsEnd,
}

/// The names the linker itself has an address for, when no object defines them.
pub(super) const EDGES: [(&str, Edge); 4] = [
    ("__init_array_start", Edge::StartsBegin),
    ("__init_array_end", Edge::StartsEnd),
    ("__fini_array_start", Edge::EndsBegin),
    ("__fini_array_end", Edge::EndsEnd),
];

/// What a symbol comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    /// An offset in a section of an object.
    In {
        object: usize,
        section: usize,
        offset: u64,
    },
    Number(u64),
    /// A weak name that nothing defines, which is zero.
    Nothing,
    /// The base of the table of contents.
    Contents,
    Edge(Edge),
    /// A function another module has, by the number of its stub.
    Function(usize),
    /// A variable another module has, by its place in the tables.
    Variable(usize),
    /// Defined nowhere.
    Missing,
}

/// The common storage the objects ask for and none defines: each name once, with the largest size
/// and alignment.
pub(super) fn commons(objects: &[Object]) -> Vec<(&str, u64, u64)> {
    let all = || objects.iter().flat_map(|object| &object.symbols).filter(|symbol| symbol.bind != LOCAL);
    let defined: HashSet<&str> =
        all().filter(|symbol| !matches!(symbol.place, ELSEWHERE | COMMON)).map(|symbol| symbol.name.as_str()).collect();
    let mut wanted: Vec<(&str, u64, u64)> = Vec::new();
    let mut known: HashMap<&str, usize> = HashMap::new();
    for symbol in all().filter(|symbol| symbol.place == COMMON && !defined.contains(symbol.name.as_str())) {
        let at = *known.entry(&symbol.name).or_insert_with(|| {
            wanted.push((&symbol.name, 0, 1));
            wanted.len() - 1
        });
        let (_, size, align) = &mut wanted[at];
        (*size, *align) = ((*size).max(symbol.size), (*align).max(symbol.value));
    }
    wanted
}

pub(super) struct Names<'a> {
    pub(super) objects: Vec<&'a Object>,
    /// The names all objects see: the object and the symbol.
    pub(super) globals: HashMap<&'a str, (usize, usize)>,
    /// The functions and the variables other modules have, by what the objects call them.
    functions: HashMap<&'a str, usize>,
    variables: HashMap<&'a str, usize>,
    /// Of each section of descriptors or of the table of contents, the relocations of each of its
    /// entries.
    entries: HashMap<(usize, usize), HashMap<u64, Vec<usize>>>,
}

/// The bytes of one entry of a section that is reached an entry at a time.
fn entry_size(class: Option<Class>) -> Option<u64> {
    match class {
        Some(Class::Descriptors) => Some(WIDE),
        Some(Class::Contents) => Some(8),
        _ => None,
    }
}

impl<'a> Names<'a> {
    pub(super) fn new(objects: Vec<&'a Object>, functions: HashMap<&'a str, usize>, variables: HashMap<&'a str, usize>) -> Result<Self> {
        // A weak name gives way.
        let mut globals: HashMap<&str, (usize, usize)> = HashMap::new();
        let mut duplicates = Vec::new();
        for (o, object) in objects.iter().enumerate() {
            let defined = |bind: u8, place: u16| bind != LOCAL && !matches!(place, ELSEWHERE | COMMON);
            for (s, symbol) in object.symbols.iter().enumerate().filter(|(_, symbol)| defined(symbol.bind, symbol.place)) {
                match globals.get(symbol.name.as_str()) {
                    Some(&(first, old)) if objects[first].symbols[old].bind == GLOBAL && symbol.bind == GLOBAL => {
                        duplicates.push(Duplicate {
                            symbol: symbol.name.clone(),
                            first: objects[first].name.clone(),
                            second: object.name.clone(),
                        });
                    }
                    Some(_) if symbol.bind != GLOBAL => {}
                    _ => {
                        globals.insert(&symbol.name, (o, s));
                    }
                }
            }
        }
        if !duplicates.is_empty() {
            return Err(Error::Duplicate(duplicates));
        }
        let mut entries: HashMap<(usize, usize), HashMap<u64, Vec<usize>>> = HashMap::new();
        for (o, object) in objects.iter().enumerate() {
            for (s, section) in object.sections.iter().enumerate() {
                let Some(each) = entry_size(section.class()) else { continue };
                let of = entries.entry((o, s)).or_default();
                for (n, reloc) in section.relocs.iter().enumerate() {
                    of.entry(reloc.at / each).or_default().push(n);
                }
            }
        }
        Ok(Self { objects, globals, functions, variables, entries })
    }

    /// What a symbol of an object comes to.
    pub(super) fn target(&self, object: usize, symbol: usize) -> Target {
        let named = &self.objects[object].symbols[symbol];
        if named.place == ELSEWHERE || named.bind != LOCAL {
            return match self.by_name(&named.name) {
                // The first symbol of every table is the empty one, which stands for zero.
                Target::Missing if symbol == 0 => Target::Number(0),
                Target::Missing if named.bind == WEAK => Target::Nothing,
                found => found,
            };
        }
        self.defined(object, symbol)
    }

    fn defined(&self, object: usize, symbol: usize) -> Target {
        let symbol = &self.objects[object].symbols[symbol];
        match symbol.place {
            NUMBER => Target::Number(symbol.value),
            place => Target::In { object, section: usize::from(place), offset: symbol.value },
        }
    }

    pub(super) fn by_name(&self, name: &str) -> Target {
        if name == ".TOC." {
            return Target::Contents;
        }
        if let Some(&(object, symbol)) = self.globals.get(name) {
            return self.defined(object, symbol);
        }
        if let Some(&function) = self.functions.get(name) {
            return Target::Function(function);
        }
        if let Some(&variable) = self.variables.get(name) {
            return Target::Variable(variable);
        }
        EDGES.iter().find(|(edge, _)| *edge == name).map_or(Target::Missing, |&(_, edge)| Target::Edge(edge))
    }

    /// Whether an offset in a section is in a function's descriptor.
    pub(super) fn is_descriptor(&self, object: usize, section: usize) -> bool {
        self.objects[object].sections[section].class() == Some(Class::Descriptors)
    }

    /// The relocation that gives the code's address to the descriptor at an offset.
    pub(super) fn code_of(&self, object: usize, section: usize, offset: u64) -> Option<&'a Rela> {
        let relocs = &self.objects[object].sections[section].relocs;
        let of = self.entries.get(&(object, section))?.get(&(offset / WIDE))?;
        of.iter().map(|&n| &relocs[n]).find(|reloc| reloc.at == offset)
    }
}

/// What of the objects is in the program: all of it, or what something reaches. A descriptor is
/// reached by itself, and so is an entry of the table of contents.
pub(super) struct Live {
    reached: Option<HashMap<(usize, usize), HashSet<u64>>>,
}

impl Live {
    pub(super) fn all() -> Self {
        Self { reached: None }
    }

    /// What is reached from the names `roots`, the lists of functions to run, and the sections that
    /// say they stay.
    pub(super) fn from(names: &Names<'_>, roots: &[&str]) -> Self {
        let mut reached: HashMap<(usize, usize), HashSet<u64>> = HashMap::new();
        let mut open: Vec<Target> = roots.iter().map(|root| names.by_name(root)).collect();
        for (object, each) in names.objects.iter().enumerate() {
            for (section, of) in each.sections.iter().enumerate() {
                let stays = matches!(of.class(), Some(Class::Starts | Class::Ends)) || of.flags & SHF_RETAIN != 0;
                if stays && of.class().is_some() {
                    let entries = entry_size(of.class()).map_or(1, |each| of.size.div_ceil(each));
                    let offsets = (0..entries).map(|n| n * entry_size(of.class()).unwrap_or(0));
                    open.extend(offsets.map(|offset| Target::In { object, section, offset }));
                }
            }
        }
        while let Some(target) = open.pop() {
            let Target::In { object, section, offset } = target else { continue };
            let of = &names.objects[object].sections[section];
            let size = entry_size(of.class());
            let entry = size.map_or(0, |size| offset / size);
            if !reached.entry((object, section)).or_default().insert(entry) {
                continue;
            }
            let mut follow = |reloc: &Rela| {
                if reloc.kind == R_NONE {
                    return;
                }
                open.push(match names.target(object, reloc.symbol) {
                    // Which entry it is of may be said by what is added.
                    Target::In { object, section, offset } if entry_size(names.objects[object].sections[section].class()).is_some() => {
                        Target::In { object, section, offset: offset.wrapping_add_signed(reloc.addend) }
                    }
                    target => target,
                });
            };
            if size.is_some() {
                let relocs = names.entries.get(&(object, section)).and_then(|entries| entries.get(&entry));
                relocs.into_iter().flatten().for_each(|&n| follow(&of.relocs[n]));
            } else {
                of.relocs.iter().for_each(follow);
            }
        }
        Self { reached: Some(reached) }
    }

    /// Whether the entry or the section that holds an offset is in the program.
    pub(super) fn holds(&self, names: &Names<'_>, object: usize, section: usize, offset: u64) -> bool {
        let Some(reached) = &self.reached else { return true };
        let entry = entry_size(names.objects[object].sections[section].class()).map_or(0, |size| offset / size);
        reached.get(&(object, section)).is_some_and(|entries| entries.contains(&entry))
    }

    /// Whether any of a section is.
    pub(super) fn holds_some(&self, object: usize, section: usize) -> bool {
        self.reached.as_ref().is_none_or(|reached| reached.contains_key(&(object, section)))
    }
}
