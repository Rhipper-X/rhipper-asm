//! Which bytes of a ROM are code: what a run of it executed, and what can be reached from there.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::isa::{Flow, Insn, Table};

/// A part of the ROM that the processor sees in one piece: a bank, or a program that is copied to
/// the memory it runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: String,
    /// Where it is in the ROM.
    pub at: usize,
    pub len: usize,
    /// The address of its first byte when it runs.
    pub base: u32,
    /// Which of the program's processors runs it; `None` for data.
    pub cpu: Option<usize>,
    /// Whether it is always there: a jump from another region to its addresses is one to it.
    pub always: bool,
}

impl Region {
    pub fn address(&self, place: usize) -> u32 {
        self.base.wrapping_add((place - self.at) as u32)
    }

    pub fn place(&self, address: u32) -> Option<usize> {
        let away = address.wrapping_sub(self.base) as usize;
        (away < self.len).then_some(self.at + away)
    }
}

/// A place where code is known to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seed {
    pub at: usize,
    pub mode: u8,
    pub name: Option<String>,
}

/// What a run executed.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    /// The instructions, by their place in the ROM, with the mode they were decoded in.
    pub ran: BTreeMap<usize, u8>,
    /// Where jumps and calls went, by the place of the instruction.
    pub went: BTreeMap<usize, BTreeSet<usize>>,
}

/// A program: a ROM, its regions, and what is known of its code.
pub struct Program {
    pub cpus: Vec<&'static Table>,
    pub rom: Vec<u8>,
    /// In the order of the ROM, one after another, all of it.
    pub regions: Vec<Region>,
    pub seeds: Vec<Seed>,
    pub seen: Seen,
    /// The names of the hardware's registers.
    pub names: &'static [(&'static str, &'static str)],
}

/// An instruction at its place.
#[derive(Debug, Clone)]
pub struct Line {
    pub at: usize,
    pub address: u32,
    pub mode: u8,
    pub insn: Insn,
    /// Where its target is in the ROM, if it is known.
    pub to: Option<usize>,
}

/// A run of instructions with nothing between them, entered at its start alone.
#[derive(Debug, Clone)]
pub struct Function {
    pub region: usize,
    pub name: String,
    pub lines: std::ops::Range<usize>,
    pub at: usize,
    pub end: usize,
}

/// The code of a program.
pub struct Code {
    pub lines: Vec<Line>,
    pub functions: Vec<Function>,
    /// The function that starts at a place.
    pub starts: HashMap<usize, usize>,
    /// The flags something reads after each line.
    pub live: Vec<u16>,
}

impl Program {
    pub fn region(&self, place: usize) -> usize {
        self.regions.partition_point(|r| r.at <= place) - 1
    }

    /// The place that code of the region `from` means by an address.
    fn resolve(&self, from: usize, address: u32) -> Option<usize> {
        let own = &self.regions[from];
        if let Some(place) = own.place(address) {
            return Some(place);
        }
        let mut others = self.regions.iter().filter(|r| r.always && r.cpu == own.cpu).filter_map(|r| r.place(address));
        others.next().filter(|_| others.next().is_none())
    }

    /// Where the instruction at `at` goes: what the run saw where the address alone does not say.
    fn target(&self, region: usize, at: usize, insn: &Insn) -> Option<usize> {
        let address = insn.target?;
        self.resolve(region, address).or_else(|| {
            let went = self.seen.went.get(&at)?;
            let mut there = went.iter().filter(|p| {
                let r = &self.regions[self.region(**p)];
                r.address(**p) == address
            });
            there.next().filter(|_| there.next().is_none()).copied()
        })
    }

    fn read(&self, region: usize, at: usize, mode: u8, live: u16) -> Option<Insn> {
        let r = &self.regions[region];
        let table = self.cpus[r.cpu?];
        let bytes = &self.rom[at..(at + 24).min(r.at + r.len)];
        table.isa.read(bytes, r.address(at), mode, live)
    }

    /// Finds the code.
    pub fn code(&self) -> Code {
        let mut lines: BTreeMap<usize, Line> = BTreeMap::new();
        // What a byte is: nothing yet, the start of an instruction, the inside of one.
        let mut taken = vec![0u8; self.rom.len()];
        let line = |at: usize, mode: u8| -> Option<Line> {
            let region = self.region(at);
            let insn = self.read(region, at, mode, 0)?;
            let to = self.target(region, at, &insn);
            Some(Line { at, address: self.regions[region].address(at), mode, insn, to })
        };
        let free = |taken: &[u8], line: &Line| taken[line.at..line.at + line.insn.len].iter().all(|b| *b == 0);
        let take = |taken: &mut [u8], line: &Line| {
            taken[line.at..line.at + line.insn.len].fill(2);
            taken[line.at] = 1;
        };
        for (at, mode) in &self.seen.ran {
            if let Some(line) = line(*at, *mode).filter(|l| free(&taken, l)) {
                take(&mut taken, &line);
                lines.insert(*at, line);
            }
        }

        // The functions that no call the run made came back from: what follows a call of one is
        // no code (the arguments it takes from there, a table it jumps by).
        let mut comes_back: HashMap<usize, bool> = HashMap::new();
        for line in lines.values().filter(|l| l.insn.flow == Flow::Call && l.insn.cond.is_none()) {
            if let Some(to) = line.to {
                *comes_back.entry(to).or_default() |= self.seen.ran.contains_key(&(line.at + line.insn.len));
            }
        }
        let back = |to: Option<usize>| to.is_none_or(|to| comes_back.get(&to).copied().unwrap_or(true));

        // From everything known, along the flow.
        let mut open: Vec<(usize, u8)> = self.seeds.iter().map(|s| (s.at, s.mode)).collect();
        for line in lines.values() {
            open.extend(nexts(line, back(line.to)));
        }
        for (from, to) in &self.seen.went {
            let mode = lines.get(from).map_or(0, |l| l.insn.target_mode);
            open.extend(to.iter().filter(|to| !self.seen.ran.contains_key(to)).map(|to| (*to, mode)));
        }
        while let Some((start, mode)) = open.pop() {
            if start >= self.rom.len() || taken[start] != 0 {
                continue;
            }
            let region = self.region(start);
            let (mut run, mut at, mut mode) = (Vec::new(), start, mode);
            let whole = loop {
                if at >= self.rom.len() || self.region(at) != region {
                    break false;
                }
                if taken[at] == 1 {
                    break true;
                }
                let Some(line) = line(at, mode).filter(|l| !l.insn.odd && free(&taken, l)) else { break false };
                at += line.insn.len;
                mode = line.insn.mode;
                let on = goes_on(&line, back(line.to));
                run.push(line);
                if !on {
                    break true;
                }
            };
            if whole {
                for line in run {
                    open.extend(nexts(&line, false));
                    take(&mut taken, &line);
                    lines.insert(line.at, line);
                }
            }
        }
        self.functions(lines.into_values().collect())
    }

    /// Cuts the lines into functions, so that no jump goes into the middle of another one.
    fn functions(&self, lines: Vec<Line>) -> Code {
        let index: HashMap<usize, usize> = lines.iter().enumerate().map(|(i, l)| (l.at, i)).collect();
        let mut starts = vec![false; lines.len() + 1];
        starts[lines.len()] = true;
        let mut mark = |at: usize| {
            if let Some(i) = index.get(&at) {
                starts[*i] = true;
            }
        };
        self.seeds.iter().for_each(|s| mark(s.at));
        for line in lines.iter().filter(|l| l.insn.flow == Flow::Call) {
            line.to.iter().for_each(|to| mark(*to));
        }
        for (from, to) in &self.seen.went {
            // A jump whose own target is known is one inside a function, or found below.
            if index.get(from).is_none_or(|i| lines[*i].to.is_none()) {
                for to in to {
                    mark(*to);
                }
            }
        }
        // The instruction set a line is in: a function is in one.
        let set = |line: &Line| self.regions[self.region(line.at)].cpu.map(|c| self.cpus[c].isa.set(line.mode));
        for i in 0..lines.len() {
            let after = i == 0
                || lines[i - 1].at + lines[i - 1].insn.len != lines[i].at
                || self.region(lines[i - 1].at) != self.region(lines[i].at)
                || set(&lines[i - 1]) != set(&lines[i]);
            starts[i] |= after;
        }
        loop {
            let mut of = vec![0usize; lines.len()];
            let mut now = 0;
            for i in 0..lines.len() {
                if starts[i] {
                    now = i;
                }
                of[i] = now;
            }
            let mut more = false;
            for (i, line) in lines.iter().enumerate() {
                if line.insn.flow != Flow::Goto {
                    continue;
                }
                let Some(to) = line.to.and_then(|to| index.get(&to)) else { continue };
                if of[*to] != of[i] && !starts[*to] {
                    starts[*to] = true;
                    more = true;
                }
            }
            if !more {
                break;
            }
        }
        let named: HashMap<usize, &str> = self.seeds.iter().filter_map(|s| Some((s.at, s.name.as_deref()?))).collect();
        let bounds: Vec<usize> = (0..=lines.len()).filter(|i| starts[*i]).collect();
        let mut functions = Vec::new();
        for pair in bounds.windows(2) {
            let (first, last) = (&lines[pair[0]], &lines[pair[1] - 1]);
            let region = self.region(first.at);
            let name = named.get(&first.at).map_or_else(|| self.name("sub", first.at), |n| (*n).to_owned());
            functions.push(Function { region, name, lines: pair[0]..pair[1], at: first.at, end: last.at + last.insn.len });
        }
        let starts: HashMap<usize, usize> = functions.iter().enumerate().map(|(i, f)| (f.at, i)).collect();
        let live = self.live(&lines, &functions, &starts, &index);
        Code { lines, functions, starts, live }
    }

    /// A name for the place: its region, if there are several, and its address.
    pub fn name(&self, kind: &str, at: usize) -> String {
        let region = &self.regions[self.region(at)];
        if self.regions.iter().filter(|r| r.cpu.is_some()).count() > 1 {
            format!("{kind}_{}_{:04x}", region.name, region.address(at))
        } else {
            format!("{kind}_{:04x}", region.address(at))
        }
    }

    /// The flags that something reads after each line, over the whole program: into the functions
    /// that are called, and back out of them to all their callers.
    fn live(&self, lines: &[Line], functions: &[Function], starts: &HashMap<usize, usize>, index: &HashMap<usize, usize>) -> Vec<u16> {
        let all = |line: &Line| self.regions[self.region(line.at)].cpu.map_or(0, |c| self.cpus[c].isa.flags());
        let mut of = vec![0usize; lines.len()];
        for (f, function) in functions.iter().enumerate() {
            of[function.lines.clone()].fill(f);
        }
        let mut into = vec![0u16; lines.len()];
        let mut out = vec![0u16; lines.len()];
        // What is read after a function has returned. Of one that is entered from places that are
        // not known, everything.
        let mut after = vec![0u16; functions.len()];
        for (from, to) in &self.seen.went {
            if index.get(from).is_none_or(|i| lines[*i].to.is_none()) {
                for f in to.iter().filter_map(|to| starts.get(to)) {
                    after[*f] = 0xffff;
                }
            }
        }
        loop {
            let mut more = false;
            for i in (0..lines.len()).rev() {
                let line = &lines[i];
                let everything = all(line);
                let next = || lines.get(i + 1).filter(|n| n.at == line.at + line.insn.len).map_or(everything, |_| into[i + 1]);
                let there = || line.to.and_then(|to| index.get(&to)).map_or(everything, |to| into[*to]);
                let returned = after[of[i]] & everything;
                let mut now = match line.insn.flow {
                    Flow::On => next(),
                    Flow::Goto | Flow::Call => there(),
                    Flow::Back => returned,
                    Flow::Out => everything,
                };
                if line.insn.cond.is_some() || line.insn.flow == Flow::Call {
                    now |= next();
                }
                let callee = line.to.and_then(|to| starts.get(&to)).copied();
                let give = match (line.insn.flow, callee) {
                    (Flow::Call, Some(callee)) => Some((callee, next())),
                    (Flow::Goto, Some(callee)) => Some((callee, returned)),
                    // Into the function that follows.
                    _ if i + 1 == functions[of[i]].lines.end && !matches!(line.insn.flow, Flow::Back | Flow::Out) => {
                        starts.get(&(line.at + line.insn.len)).map(|f| (*f, returned))
                    }
                    _ => None,
                };
                if let Some((callee, flags)) = give
                    && after[callee] | flags != after[callee]
                {
                    after[callee] |= flags;
                    more = true;
                }
                // What is done under a condition may not be done: its flags may be the old ones.
                let surely = if line.insn.cond.is_some() { 0 } else { line.insn.writes };
                let start = line.insn.reads | now & !surely;
                more |= into[i] != start || out[i] != now;
                into[i] = start;
                out[i] = now;
            }
            if !more {
                return out;
            }
        }
    }
}

/// Whether the instruction after the line is reached from it.
fn goes_on(line: &Line, back: bool) -> bool {
    match line.insn.flow {
        Flow::On => true,
        Flow::Call => back || line.insn.cond.is_some(),
        Flow::Goto | Flow::Back | Flow::Out => line.insn.cond.is_some(),
    }
}

fn nexts(line: &Line, on: bool) -> Vec<(usize, u8)> {
    let mut out: Vec<_> = line.to.map(|to| (to, line.insn.target_mode)).into_iter().collect();
    if on && goes_on(line, on) {
        out.push((line.at + line.insn.len, line.insn.mode));
    }
    out
}
