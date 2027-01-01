//! The link itself, in six steps:
//!
//! 1. Names. Every symbol that is not local goes into one table. A strong definition beats
//!    common storage, which beats a weak one; two strong ones are an error that names both
//!    objects. The layout's own names are strong definitions too.
//! 2. Archives. A member is taken when it defines a name that is wanted and not yet defined,
//!    over and over until nothing more is taken.
//! 3. Common storage gets sections of its own, which the layout places under `COMMON`.
//! 4. Reach, when asked: from the entry and the layout's `keep` groups, a section is kept when a
//!    relocation of a kept section names it. The rest is dropped and listed in the map.
//! 5. Places. The outputs of each region follow each other; in an output the groups follow each
//!    other, and in a group the sections come object by object, each at its own alignment.
//! 6. Bytes. Each section is copied to its place and its relocations are done. A name that is
//!    used and defined nowhere is an error here, with the object and section that use it, so a
//!    dropped section's names do not count.

use std::collections::HashMap;

use crate::image::{Image, Map, MapOutput, Piece, Segment, Symbol, SymbolKind};
use crate::layout::{Edge, Layout};
use crate::object::{
    Bind, Object, Place, SHF_ALLOC, SHF_EXECINSTR, SHF_WRITE, SHT_NOBITS, STT_FILE, STT_FUNC, STT_OBJECT, STT_SECTION, Section,
};
use crate::reloc::{Site, Target};
use crate::{Archive, Duplicate, Error, Result, Undefined};

/// The object index that stands for the layout in a definition.
const LAYOUT: usize = usize::MAX;

/// Where a defined name is.
#[derive(Debug, Clone, Copy)]
enum Home {
    /// Object, section, offset.
    Section(usize, usize, u32),
    Absolute(u32),
    Common {
        size: u32,
        align: u32,
    },
    /// At an address the layout gives once the sections are placed.
    Layout,
}

#[derive(Debug, Clone, Copy)]
struct Def {
    home: Home,
    weak: bool,
    /// The object that defines it.
    by: usize,
    size: u32,
    kind: u8,
}

impl Def {
    /// Which of two definitions stays: the higher one.
    fn rank(&self) -> u8 {
        match (self.weak, self.home) {
            (true, _) => 0,
            (false, Home::Common { .. }) => 1,
            _ => 2,
        }
    }
}

#[derive(Debug, Default)]
struct Global {
    def: Option<Def>,
    /// Something names it and is not content with it being absent.
    wanted: bool,
}

/// A linker for one layout: give it objects and archives, then [`Linker::link`].
#[derive(Debug)]
pub struct Linker<'a> {
    layout: &'a Layout,
    gc: bool,
    entry: Option<String>,
    objects: Vec<Object>,
    archives: Vec<Archive>,
}

impl<'a> Linker<'a> {
    pub fn new(layout: &'a Layout) -> Self {
        Self { layout, gc: false, entry: None, objects: Vec::new(), archives: Vec::new() }
    }

    /// Drops the sections nothing reaches from the entry and the layout's `keep` groups.
    #[must_use]
    pub fn gc(mut self, on: bool) -> Self {
        self.gc = on;
        self
    }

    /// Starts the program at this symbol and not at the layout's.
    #[must_use]
    pub fn entry(mut self, symbol: &str) -> Self {
        self.entry = Some(symbol.to_owned());
        self
    }

    /// Adds a file: an archive when it starts as one, else an object.
    ///
    /// # Errors
    /// When the file does not parse, or is not for the layout's processor.
    pub fn add(&mut self, name: &str, file: &[u8]) -> Result<()> {
        if Archive::is(file) {
            self.add_archive(Archive::parse(name, file)?);
            Ok(())
        } else {
            self.add_object(Object::parse(name, file)?)
        }
    }

    /// Adds a read object, which is linked in whether anything names it or not.
    ///
    /// # Errors
    /// When the object is not relocatable, or not for the layout's processor and byte order.
    pub fn add_object(&mut self, object: Object) -> Result<()> {
        fits(self.layout, &object)?;
        self.objects.push(object);
        Ok(())
    }

    /// Adds a read archive, whose members are taken as they are needed.
    pub fn add_archive(&mut self, archive: Archive) {
        self.archives.push(archive);
    }

    /// Links what was added.
    ///
    /// # Errors
    /// See [`Error`]: names undefined or defined twice, a section without a place, a region that
    /// is too small, a relocation that cannot be done, or no entry.
    pub fn link(self) -> Result<Image> {
        let entry = self.entry.unwrap_or_else(|| self.layout.entry.clone());
        let mut work = Work { layout: self.layout, objects: Vec::new(), globals: HashMap::new(), duplicates: Vec::new() };
        for name in self.layout.names() {
            let def = Def { home: Home::Layout, weak: false, by: LAYOUT, size: 0, kind: 0 };
            work.globals.entry(name.to_owned()).or_default().def = Some(def);
        }
        work.globals.entry(entry.clone()).or_default().wanted = true;
        for object in self.objects {
            work.take(object);
        }
        work.pull(self.archives)?;
        if !work.duplicates.is_empty() {
            return Err(Error::Duplicate(work.duplicates));
        }
        work.give_common_storage();
        work.finish(&entry, self.gc)
    }
}

/// An object is one the layout's processor runs.
fn fits(layout: &Layout, object: &Object) -> Result<()> {
    let bad = |what: String| Err(Error::Object { name: object.name.clone(), what });
    if !object.relocatable {
        return bad("it is a linked program, not a relocatable object".to_owned());
    }
    if object.machine != layout.machine || object.big != layout.big {
        let order = |big| if big { "big" } else { "little" };
        return bad(format!(
            "it is for {} {}-endian, and the layout is for {} {}-endian",
            object.machine.name(),
            order(object.big),
            layout.machine.name(),
            order(layout.big)
        ));
    }
    Ok(())
}

fn align_up(value: u64, align: u32) -> u64 {
    value.next_multiple_of(u64::from(align.max(1)))
}

/// What a relocation's symbol comes to.
enum Found {
    At(u32),
    /// A weak name nobody defines.
    Absent,
    Undefined,
    /// In a section that has no place in the program.
    LeftOut(usize, usize),
}

/// The state of one link.
struct Work<'a> {
    layout: &'a Layout,
    objects: Vec<Object>,
    globals: HashMap<String, Global>,
    duplicates: Vec<Duplicate>,
}

/// Where each section went.
#[derive(Default)]
struct Places {
    /// For each object and section its address, when it has one.
    address: Vec<Vec<Option<u32>>>,
    /// The layout's names.
    names: HashMap<String, u32>,
}

/// One output with its sections placed.
struct Placed {
    address: u32,
    size: u32,
    align: u32,
    /// Object, section, address.
    pieces: Vec<(usize, usize, u32)>,
}

impl Work<'_> {
    fn name_of(&self, object: usize) -> String {
        if object == LAYOUT { "the layout".to_owned() } else { self.objects[object].name.clone() }
    }

    /// Adds an object and puts its names into the table.
    fn take(&mut self, object: Object) {
        let index = self.objects.len();
        self.objects.push(object);
        for n in 0..self.objects[index].symbols.len() {
            let symbol = &self.objects[index].symbols[n];
            if symbol.bind == Bind::Local || symbol.name.is_empty() {
                continue;
            }
            let weak = symbol.bind == Bind::Weak;
            let home = match symbol.place {
                Place::Undefined => None,
                Place::Absolute => Some(Home::Absolute(symbol.value)),
                Place::Common => Some(Home::Common { size: symbol.size, align: symbol.value.max(1) }),
                Place::Section(section) => Some(Home::Section(index, section, symbol.value)),
            };
            let (name, size, kind) = (symbol.name.clone(), symbol.size, symbol.kind);
            let global = self.globals.entry(name.clone()).or_default();
            let Some(home) = home else {
                global.wanted |= !weak;
                continue;
            };
            let new = Def { home, weak, by: index, size, kind };
            let Some(old) = &mut global.def else {
                global.def = Some(new);
                continue;
            };
            match (old.rank(), new.rank()) {
                // Two requests for common storage are one, of the larger size.
                (1, 1) => {
                    if let (Home::Common { size, align }, Home::Common { size: more, align: wider }) = (&mut old.home, new.home) {
                        *size = (*size).max(more);
                        *align = (*align).max(wider);
                        old.size = *size;
                    }
                }
                (2, 2) => {
                    let first = old.by;
                    let (first, second) = (self.name_of(first), self.name_of(index));
                    self.duplicates.push(Duplicate { symbol: name, first, second });
                }
                (has, comes) if comes > has => *old = new,
                _ => {}
            }
        }
    }

    /// Takes the archives' members that define what is wanted, until none does.
    fn pull(&mut self, archives: Vec<Archive>) -> Result<()> {
        let mut rest: Vec<Vec<Option<Object>>> = archives.into_iter().map(|a| a.members.into_iter().map(Some).collect()).collect();
        loop {
            let mut took = false;
            for member in rest.iter_mut().flatten() {
                let needed = member.as_ref().is_some_and(|object| {
                    object.symbols.iter().any(|s| {
                        s.bind != Bind::Local
                            && matches!(s.place, Place::Section(_) | Place::Absolute)
                            && self.globals.get(&s.name).is_some_and(|g| g.wanted && g.def.is_none())
                    })
                });
                if needed && let Some(object) = member.take() {
                    fits(self.layout, &object)?;
                    self.take(object);
                    took = true;
                }
            }
            if !took {
                return Ok(());
            }
        }
    }

    /// Makes an object of the common storage: a zeroed section named `COMMON` for each name.
    fn give_common_storage(&mut self) {
        let mut common: Vec<(String, u32, u32)> = self
            .globals
            .iter()
            .filter_map(|(name, global)| match global.def?.home {
                Home::Common { size, align } => Some((name.clone(), size, align)),
                _ => None,
            })
            .collect();
        if common.is_empty() {
            return;
        }
        common.sort();
        let index = self.objects.len();
        let mut sections = vec![Section::default()];
        for (name, size, align) in common {
            let def = self.globals.get_mut(&name).and_then(|g| g.def.as_mut()).expect("the name was just found in the table");
            def.home = Home::Section(index, sections.len(), 0);
            def.kind = STT_OBJECT;
            sections.push(Section {
                name: "COMMON".to_owned(),
                kind: SHT_NOBITS,
                flags: SHF_ALLOC | SHF_WRITE,
                size,
                align,
                ..Section::default()
            });
        }
        self.objects.push(Object {
            name: "(common storage)".to_owned(),
            machine: self.layout.machine,
            big: self.layout.big,
            flags: 0,
            relocatable: true,
            entry: 0,
            gp: 0,
            sections,
            symbols: Vec::new(),
        });
    }

    /// The section a relocation's symbol is in.
    fn section_of(&self, object: usize, symbol: usize) -> Option<(usize, usize)> {
        let symbol = &self.objects[object].symbols[symbol];
        if symbol.bind == Bind::Local {
            return match symbol.place {
                Place::Section(section) => Some((object, section)),
                _ => None,
            };
        }
        match self.globals.get(&symbol.name)?.def?.home {
            Home::Section(object, section, _) => Some((object, section)),
            _ => None,
        }
    }

    /// The address of a global name, once the sections are placed.
    fn global(&self, name: &str, places: &Places) -> Option<Found> {
        Some(match self.globals.get(name)?.def?.home {
            Home::Section(object, section, value) => match places.address[object][section] {
                Some(address) => Found::At(address.wrapping_add(value)),
                None => Found::LeftOut(object, section),
            },
            Home::Absolute(value) => Found::At(value),
            Home::Layout => Found::At(places.names[name]),
            Home::Common { .. } => unreachable!("common storage was given sections before anything was placed"),
        })
    }

    fn address_of(&self, name: &str, places: &Places) -> Option<u32> {
        match self.global(name, places)? {
            Found::At(address) => Some(address),
            _ => None,
        }
    }

    /// What a relocation's symbol comes to.
    fn find(&self, object: usize, symbol: usize, places: &Places) -> Found {
        let named = &self.objects[object].symbols[symbol];
        if named.bind != Bind::Local {
            return self.global(&named.name, places).unwrap_or(if named.bind == Bind::Weak { Found::Absent } else { Found::Undefined });
        }
        match named.place {
            Place::Section(section) => match places.address[object][section] {
                Some(address) => Found::At(address.wrapping_add(named.value)),
                None => Found::LeftOut(object, section),
            },
            Place::Absolute => Found::At(named.value),
            // The first symbol of every table is the empty one, which stands for zero.
            _ if symbol == 0 => Found::At(0),
            _ => Found::Undefined,
        }
    }

    /// Which sections stay: all that the program keeps in memory, or with `gc` the ones reached
    /// from the entry and the `keep` groups.
    fn reach(&self, entry: &str, gc: bool, wanted: &[Vec<bool>]) -> Vec<Vec<bool>> {
        if !gc {
            return wanted.to_vec();
        }
        let mut live: Vec<Vec<bool>> = wanted.iter().map(|o| vec![false; o.len()]).collect();
        let mut todo = Vec::new();
        for (o, object) in self.objects.iter().enumerate() {
            for (s, section) in object.sections.iter().enumerate() {
                let kept =
                    self.layout.place_of(&section.name).is_some_and(|(output, group)| self.layout.outputs[output].groups[group].keep);
                if wanted[o][s] && kept {
                    todo.push((o, s));
                }
            }
        }
        if let Some(Def { home: Home::Section(o, s, _), .. }) = self.globals.get(entry).and_then(|g| g.def) {
            todo.push((o, s));
        }
        while let Some((o, s)) = todo.pop() {
            if !wanted[o][s] || std::mem::replace(&mut live[o][s], true) {
                continue;
            }
            todo.extend(self.objects[o].sections[s].relocs.iter().filter_map(|r| self.section_of(o, r.symbol)));
        }
        live
    }

    /// Places the sections, does their relocations and makes the image.
    fn finish(self, entry: &str, gc: bool) -> Result<Image> {
        let layout = self.layout;
        // What the program keeps in memory and the layout does not leave out.
        let wanted: Vec<Vec<bool>> =
            self.objects.iter().map(|o| o.sections.iter().map(|s| s.allocated() && !layout.discards(&s.name)).collect()).collect();
        let live = self.reach(entry, gc, &wanted);

        // The sections of each output and group, object by object.
        let mut members: Vec<Vec<Vec<(usize, usize)>>> = layout.outputs.iter().map(|o| vec![Vec::new(); o.groups.len()]).collect();
        let mut dropped = Vec::new();
        for (o, object) in self.objects.iter().enumerate() {
            for (s, section) in object.sections.iter().enumerate() {
                if live[o][s] {
                    let (output, group) = layout
                        .place_of(&section.name)
                        .ok_or_else(|| Error::NoPlace { object: object.name.clone(), section: section.name.clone() })?;
                    members[output][group].push((o, s));
                } else if wanted[o][s] {
                    dropped.push((object.name.clone(), section.name.clone()));
                }
            }
        }

        let mut places = Places { address: self.objects.iter().map(|o| vec![None; o.sections.len()]).collect(), names: HashMap::new() };
        let mut cursors: HashMap<&str, u64> = layout.regions.iter().map(|r| (r.name.as_str(), u64::from(r.start))).collect();
        let mut placed = Vec::with_capacity(layout.outputs.len());
        for (output, members) in layout.outputs.iter().zip(&members) {
            let region = layout.region(&output.region);
            let cursor = cursors.get_mut(output.region.as_str()).expect("every region has a cursor");
            let sections = || members.iter().flatten().map(|&(o, s)| (o, s, &self.objects[o].sections[s]));
            let align = sections().map(|(_, _, section)| section.align).fold(output.align, u32::max);
            let start = align_up(align_up(*cursor, output.align), align);
            let mut at = start;
            let mut pieces = Vec::new();
            for (o, s, section) in sections() {
                at = align_up(at, section.align);
                places.address[o][s] = Some(at as u32);
                pieces.push((o, s, at as u32));
                at += u64::from(section.size);
            }
            let end = u64::from(region.start) + u64::from(region.size);
            if at > end {
                return Err(Error::Full { region: region.name.clone(), output: output.name.clone(), over: (at - end) as u32 });
            }
            *cursor = at;
            let (address, size) = (start as u32, (at - start) as u32);
            for mark in &output.marks {
                let edge = if mark.edge == Edge::Start { address } else { address.wrapping_add(size) };
                places.names.insert(mark.name.clone(), edge.wrapping_add(mark.offset));
            }
            placed.push(Placed { address, size, align, pieces });
        }
        places.names.extend(layout.defines.iter().cloned());

        // The bytes of each output with something in it.
        let gp = self.address_of("_gp", &places);
        let mut undefined: Vec<Undefined> = Vec::new();
        let mut segments = Vec::new();
        let mut segment_of = vec![None; placed.len()];
        for (n, (output, at)) in layout.outputs.iter().zip(&placed).enumerate() {
            if at.size == 0 {
                continue;
            }
            let sections = || at.pieces.iter().map(|&(o, s, _)| &self.objects[o].sections[s]);
            let zeroed = sections().all(Section::zeroed);
            let mut bytes = if zeroed { Vec::new() } else { vec![0; at.size as usize] };
            for &(o, s, address) in &at.pieces {
                let (object, section) = (&self.objects[o], &self.objects[o].sections[s]);
                if section.zeroed() || section.size == 0 {
                    continue;
                }
                let from = (address - at.address) as usize;
                let out = &mut bytes[from..from + section.size as usize];
                if section.bytes.len() != out.len() {
                    return Err(Error::Object { name: object.name.clone(), what: format!("{} is shorter than it says", section.name) });
                }
                out.copy_from_slice(&section.bytes);
                let site = Site {
                    machine: layout.machine,
                    big: layout.big,
                    original: &section.bytes,
                    address,
                    relocs: &section.relocs,
                    gp,
                    own_gp: object.gp,
                };
                for (index, reloc) in section.relocs.iter().enumerate() {
                    let wrong =
                        |what: String| Error::Relocation { object: object.name.clone(), section: section.name.clone(), at: reloc.at, what };
                    let named = &object.symbols[reloc.symbol];
                    let local = named.bind == Bind::Local;
                    let target = match self.find(o, reloc.symbol, &places) {
                        Found::At(address) => Target { address, local, absent: false },
                        Found::Absent => Target { address: 0, local, absent: true },
                        Found::Undefined => {
                            if !undefined.iter().any(|u| u.symbol == named.name && u.object == object.name) {
                                undefined.push(Undefined {
                                    symbol: named.name.clone(),
                                    object: object.name.clone(),
                                    section: section.name.clone(),
                                });
                            }
                            continue;
                        }
                        Found::LeftOut(o, s) => {
                            let (other, left) = (&self.objects[o], &self.objects[o].sections[s]);
                            return Err(wrong(format!("it names {} of {}, which is not part of the program", left.name, other.name)));
                        }
                    };
                    site.apply(out, index, target).map_err(wrong)?;
                }
            }
            segment_of[n] = Some(segments.len());
            let flags = sections().fold(0, |all, section| all | section.flags);
            segments.push(Segment {
                name: output.name.clone(),
                address: at.address,
                size: at.size,
                align: at.align,
                bytes,
                write: flags & SHF_WRITE != 0,
                execute: flags & SHF_EXECINSTR != 0,
            });
        }
        if !undefined.is_empty() {
            return Err(Error::Undefined(undefined));
        }
        let entry = self.address_of(entry, &places).ok_or_else(|| Error::NoEntry(entry.to_owned()))?;

        // The symbols: the global ones by name, then each object's local ones.
        let output_of = |o: usize, s: usize| layout.place_of(&self.objects[o].sections[s].name).and_then(|(output, _)| segment_of[output]);
        let kind = |kind: u8| match kind {
            STT_FUNC => SymbolKind::Function,
            STT_OBJECT => SymbolKind::Object,
            _ => SymbolKind::Other,
        };
        let mut symbols = Vec::new();
        for (name, global) in &self.globals {
            let (Some(def), Some(address)) = (global.def, self.address_of(name, &places)) else { continue };
            let segment = match def.home {
                Home::Section(o, s, _) => output_of(o, s),
                _ => None,
            };
            symbols.push(Symbol { name: name.clone(), address, size: def.size, kind: kind(def.kind), global: true, segment });
        }
        symbols.sort_by(|a, b| a.name.cmp(&b.name));
        let mut by_address: Vec<(u32, String)> = symbols.iter().map(|s| (s.address, s.name.clone())).collect();
        by_address.sort();
        for (o, object) in self.objects.iter().enumerate() {
            for symbol in &object.symbols {
                let Place::Section(s) = symbol.place else { continue };
                let Some(address) = places.address[o][s] else { continue };
                if symbol.bind == Bind::Local && !symbol.name.is_empty() && !matches!(symbol.kind, STT_SECTION | STT_FILE) {
                    symbols.push(Symbol {
                        name: symbol.name.clone(),
                        address: address.wrapping_add(symbol.value),
                        size: symbol.size,
                        kind: kind(symbol.kind),
                        global: false,
                        segment: output_of(o, s),
                    });
                }
            }
        }

        let outputs = layout
            .outputs
            .iter()
            .zip(&placed)
            .map(|(output, at)| MapOutput {
                name: output.name.clone(),
                address: at.address,
                size: at.size,
                pieces: at
                    .pieces
                    .iter()
                    .map(|&(o, s, address)| {
                        let (object, section) = (&self.objects[o], &self.objects[o].sections[s]);
                        Piece { object: object.name.clone(), section: section.name.clone(), address, size: section.size }
                    })
                    .collect(),
            })
            .collect();
        Ok(Image {
            machine: layout.machine,
            big: layout.big,
            flags: self.objects.first().map_or(0, |o| o.flags),
            entry,
            segments,
            symbols,
            map: Map { outputs, dropped, symbols: by_address },
        })
    }
}
