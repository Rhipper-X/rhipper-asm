//! The tables of the libraries a program or a module exports and imports, as the loader reads them.

use super::Program;

/// The sizes of an exported and an imported library's entry.
const EXPORTED: usize = 0x1c;
const IMPORTED: usize = 0x2c;

/// A place in the program that refers to another module's variable: what the loader writes there
/// (a relocation's kind), where, and what it adds to the variable's address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Reference {
    pub(super) kind: u32,
    pub(super) at: u32,
    pub(super) added: u32,
}

/// The tables' bytes: the entries of the exported libraries, those of the imported ones, then
/// what they point at.
pub(super) struct Tables {
    pub(super) bytes: Vec<u8>,
    /// The offsets of the words that hold an address, which a module's loader moves.
    pub(super) addresses: Vec<usize>,
    /// Where the exported libraries' entries end, and the imported ones'.
    pub(super) exported: usize,
    pub(super) entries: usize,
}

impl Tables {
    fn put16(&mut self, at: usize, value: u16) {
        self.bytes[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }

    fn address(&mut self, at: usize, value: u32) {
        self.bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
        self.addresses.push(at);
    }

    fn add(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn add_address(&mut self, value: u32) {
        self.addresses.push(self.bytes.len());
        self.add(value);
    }

    fn add_name(&mut self, name: &str) {
        self.bytes.extend_from_slice(name.as_bytes());
        self.bytes.push(0);
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
    }
}

/// A library with the places of its functions and of its variables in the program's lists.
pub(super) type Library<'a> = (&'a str, Vec<usize>, Vec<usize>);

impl Program {
    /// The imports by library, in the order each library is first named. A function's number among
    /// the stubs, and a variable's among the variables, is its place in that order.
    pub(super) fn libraries(&self) -> Vec<Library<'_>> {
        let mut all: Vec<Library<'_>> = Vec::new();
        let functions = self.imports.iter().enumerate().map(|import| (import, true));
        for ((n, import), function) in functions.chain(self.variable_imports.iter().enumerate().map(|import| (import, false))) {
            let at = all.iter().position(|(library, ..)| *library == import.library).unwrap_or_else(|| {
                all.push((&import.library, Vec::new(), Vec::new()));
                all.len() - 1
            });
            if function { &mut all[at].1 } else { &mut all[at].2 }.push(n);
        }
        all
    }

    /// The tables, to be at `at`, with the places the loader fills at `places`. `references` has,
    /// for each variable in the libraries' order, the places that refer to it.
    pub(super) fn tables(&self, at: u32, places: u32, references: &[Vec<Reference>], address_of: &dyn Fn(&str) -> u32) -> Tables {
        // Each exported library with its functions' and its variables' numbers and names.
        type Exported<'a> = (Option<&'a str>, [Vec<(u32, &'a str)>; 2]);
        let mut exported: Vec<Exported<'_>> = Vec::new();
        for (kind, exports) in [&self.exports, &self.variable_exports].into_iter().enumerate() {
            for export in exports {
                let library = export.library.as_deref();
                let found = exported.iter().position(|(known, _)| *known == library).unwrap_or_else(|| {
                    exported.push((library, [Vec::new(), Vec::new()]));
                    exported.len() - 1
                });
                exported[found].1[kind].push((export.id, &export.symbol));
            }
        }
        let imported = self.libraries();
        let split = exported.len() * EXPORTED;
        let entries = split + imported.len() * IMPORTED;
        let mut out = Tables { bytes: vec![0; entries], addresses: Vec::new(), exported: split, entries };
        let here = |out: &Tables| at + out.bytes.len() as u32;

        for (n, (library, lists)) in exported.iter().enumerate() {
            let entry = n * EXPORTED;
            out.bytes[entry] = EXPORTED as u8;
            // The attributes: the program's own entries, or a library others link with.
            out.put16(entry + 4, if library.is_some() { 1 } else { 0x8000 });
            out.put16(entry + 6, lists[0].len() as u16);
            out.put16(entry + 8, lists[1].len() as u16);
            let numbers = here(&out);
            lists.iter().flatten().for_each(|&(id, _)| out.add(id));
            let addresses = here(&out);
            lists.iter().flatten().for_each(|&(_, symbol)| out.add_address(address_of(symbol)));
            if let Some(library) = library {
                let name = here(&out);
                out.add_name(library);
                out.address(entry + 0x10, name);
            }
            out.address(entry + 0x14, numbers);
            out.address(entry + 0x18, addresses);
        }

        let (mut stub, mut variable) = (0, 0);
        for (n, (library, functions, variables)) in imported.iter().enumerate() {
            let entry = split + n * IMPORTED;
            out.bytes[entry] = IMPORTED as u8;
            out.put16(entry + 2, 1);
            out.put16(entry + 4, 9);
            out.put16(entry + 6, functions.len() as u16);
            out.put16(entry + 8, variables.len() as u16);
            let numbers = here(&out);
            for &import in functions {
                out.add(self.imports[import].id);
            }
            let name = here(&out);
            out.add_name(library);
            out.address(entry + 0x10, name);
            out.address(entry + 0x14, numbers);
            out.address(entry + 0x18, places + 4 * stub);
            stub += functions.len() as u32;
            if variables.is_empty() {
                continue;
            }
            let numbers = here(&out);
            for &import in variables {
                out.add(self.variable_imports[import].id);
            }
            // Of each variable, a list of the places that refer to it, which a kind of zero ends.
            let mut lists = Vec::with_capacity(variables.len());
            for list in &references[variable..variable + variables.len()] {
                lists.push(here(&out));
                for reference in list {
                    out.add(reference.kind);
                    out.add_address(reference.at);
                    out.add(reference.added);
                }
                (0..3).for_each(|_| out.add(0));
            }
            variable += variables.len();
            let places = here(&out);
            for list in lists {
                out.add_address(list);
            }
            out.address(entry + 0x1c, numbers);
            out.address(entry + 0x20, places);
        }
        out
    }
}
