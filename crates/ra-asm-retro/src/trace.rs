//! What a run of a ROM in its machine says of its code: which bytes were instructions, at what
//! addresses, and where the jumps went that the bytes alone do not tell.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

use crate::code::{Flow, Program, Region, Seen};

/// Kept by a machine while it runs, once [`Trace::start`] was called.
#[derive(Debug, Clone, Default)]
pub struct Trace {
    /// For each byte of the ROM the address and the mode it was run at, and that it was.
    ran: Vec<u64>,
    went: HashSet<(u32, u32)>,
    /// Where the last instruction was.
    last: Option<u32>,
    outside: HashSet<u32>,
}

const RAN: u64 = 1 << 63;

impl Trace {
    pub fn start(&mut self, size: usize) {
        self.ran = vec![0; size];
        self.went.clear();
        self.last = None;
    }

    pub fn on(&self) -> bool {
        !self.ran.is_empty()
    }

    /// An instruction at `place` of the ROM is about to run at `address`.
    pub fn note(&mut self, place: usize, address: u32, mode: u8) {
        let Some(slot) = self.ran.get_mut(place) else { return };
        *slot = RAN | u64::from(mode) << 32 | u64::from(address);
        let place = place as u32;
        if let Some(last) = self.last
            && (place <= last || place > last + 7)
        {
            self.went.insert((last, place));
        }
        self.last = Some(place);
    }

    /// An interrupt was taken, or something that is not from the ROM runs: what runs next is not
    /// where the last instruction went.
    pub fn cut(&mut self) {
        self.last = None;
    }

    /// An instruction ran that is not in the ROM as it is: the program unpacked it, or made it.
    pub fn note_outside(&mut self, address: u32) {
        self.outside.insert(address);
    }

    /// How many such instructions there were.
    pub fn outside(&self) -> usize {
        self.outside.len()
    }

    /// Whether the byte of the ROM started an instruction.
    pub fn has(&self, place: usize) -> bool {
        self.ran.get(place).is_some_and(|r| r & RAN != 0)
    }

    /// The address most of a part of the ROM ran at, for its first byte.
    pub fn base(&self, at: usize, len: usize) -> Option<u32> {
        self.base_where(at, len, |_| true)
    }

    /// The same, by the instructions that ran at some addresses alone.
    pub fn base_where(&self, at: usize, len: usize, which: impl Fn(u32) -> bool) -> Option<u32> {
        let mut votes: BTreeMap<u32, usize> = BTreeMap::new();
        for (i, slot) in self.ran.get(at..at + len)?.iter().enumerate().filter(|(_, s)| **s & RAN != 0) {
            if which(*slot as u32) {
                *votes.entry((*slot as u32).wrapping_sub(i as u32)).or_default() += 1;
            }
        }
        votes.into_iter().max_by_key(|(_, n)| *n).map(|(base, _)| base)
    }

    /// The instructions that ran: the place of each, its address and its mode.
    pub fn ran(&self) -> impl Iterator<Item = (usize, u32, u8)> + '_ {
        let all = self.ran.iter().enumerate().filter(|(_, s)| **s & RAN != 0);
        all.map(|(place, slot)| (place, *slot as u32, (*slot >> 32) as u8 & 0x7f))
    }

    /// The parts of the ROM that ran at one distance from their places: where each starts, and the
    /// address of its first byte. A program that is copied before it runs is one, or several.
    pub fn pieces(&self) -> Vec<(usize, u32)> {
        let mut runs: Vec<(usize, u32, usize)> = Vec::new();
        for (place, slot) in self.ran.iter().enumerate().filter(|(_, s)| **s & RAN != 0) {
            let away = (*slot as u32).wrapping_sub(place as u32);
            match runs.last_mut() {
                Some((_, last, count)) if *last == away => *count += 1,
                _ => runs.push((place, away, 1)),
            }
        }
        // A few instructions that also ran somewhere else make no part.
        runs.retain(|(.., count)| *count >= 6);
        runs.dedup_by_key(|(_, away, _)| *away);
        runs.into_iter().map(|(place, away, _)| (place, away.wrapping_add(place as u32))).collect()
    }

    /// What was seen, for a program whose regions are settled.
    pub fn seen(&self, program: &Program) -> Seen {
        let mut seen = Seen::default();
        for (place, slot) in self.ran.iter().enumerate().filter(|(_, s)| **s & RAN != 0) {
            if program.regions[program.region(place)].cpu.is_some() {
                seen.ran.insert(place, (*slot >> 32) as u8 & 0x7f);
            }
        }
        let read = |place: usize| {
            let region = &program.regions[program.region(place)];
            let table = program.cpus[region.cpu?];
            let bytes = &program.rom[place..(place + 24).min(region.at + region.len)];
            Some((region, table.isa.read(bytes, region.address(place), *seen.ran.get(&place)?, 0)?))
        };
        // The places calls come back to.
        let after: HashSet<usize> =
            seen.ran.keys().filter_map(|at| read(*at).filter(|(_, i)| i.flow == Flow::Call).map(|(_, i)| at + i.len)).collect();
        let mut went: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for (from, to) in &self.went {
            let (from, to) = (*from as usize, *to as usize);
            let Some((region, insn)) = read(from) else { continue };
            let there: &Region = &program.regions[program.region(to)];
            let real = match insn.flow {
                Flow::On => false,
                Flow::Back => !after.contains(&to),
                Flow::Out => true,
                // The bytes have the address, and only the bank may be news.
                Flow::Goto | Flow::Call => match insn.target {
                    Some(target) => target == there.address(to) && region.place(target).is_none(),
                    None => true,
                },
            };
            if real {
                went.entry(from).or_default().insert(to);
            }
        }
        seen.went = went;
        seen
    }
}

const NOWHERE: u32 = u32::MAX;

/// Where in the ROM each byte of a memory was copied from, so that a program that runs in it is
/// known for what it is. A byte that is written is the one that was just read, if it is the same.
#[derive(Debug, Clone, Default)]
pub struct Origin {
    of: Vec<u32>,
    read: VecDeque<(u8, u32)>,
}

impl Origin {
    pub fn new(size: usize) -> Self {
        Self { of: vec![NOWHERE; size], read: VecDeque::new() }
    }

    /// The program read a byte that is at `place` of the ROM.
    pub fn read(&mut self, place: usize, value: u8) {
        if self.read.len() == 64 {
            self.read.pop_front();
        }
        self.read.push_back((value, place as u32));
    }

    /// The program read a byte of the memory, which may itself be a copy.
    pub fn read_copy(&mut self, at: usize, value: u8) {
        if self.of[at] != NOWHERE {
            self.read(self.of[at] as usize, value);
        }
    }

    /// The program wrote a byte of the memory.
    pub fn write(&mut self, at: usize, value: u8) {
        let found = self.read.iter().position(|(v, _)| *v == value);
        self.of[at] = found.map_or(NOWHERE, |i| self.read[i].1);
        if let Some(i) = found {
            self.read.drain(..=i);
        }
    }

    /// A device copied a byte of the ROM.
    pub fn set(&mut self, at: usize, place: Option<usize>) {
        self.of[at] = place.map_or(NOWHERE, |p| p as u32);
    }

    /// The place in the ROM that the byte at `at` seems to be from.
    pub fn of(&self, at: usize) -> Option<usize> {
        self.of.get(at).filter(|p| **p != NOWHERE).map(|p| *p as usize)
    }

    /// The place in the ROM of the byte at `at`, if it was copied from there with most of what is
    /// around it. A program that changes itself has changed some.
    pub fn around(&self, at: usize) -> Option<usize> {
        let place = *self.of.get(at).filter(|p| **p != NOWHERE)?;
        let beside = |away: usize, sign: i64| {
            let of = self.of.get((at as i64 + sign * away as i64) as usize);
            of.is_some_and(|p| i64::from(*p) == i64::from(place) + sign * away as i64)
        };
        let count = (1..=6).filter(|n| beside(*n, 1)).count() + (1..=6).filter(|n| beside(*n, -1)).count();
        (count >= 5).then_some(place as usize)
    }

    /// The place in the ROM of the bytes at `at`, if all of them are a copy of one piece of it.
    pub fn place(&self, at: usize, len: usize) -> Option<usize> {
        let first = *self.of.get(at).filter(|p| **p != NOWHERE)?;
        self.of.get(at..at + len)?.iter().enumerate().all(|(i, p)| *p == first + i as u32).then_some(first as usize)
    }
}

/// The regions of a ROM whose programs run where they are copied to, by what a run saw. What lies
/// between two of them belongs to the first.
pub fn regions(pieces: &[(usize, u32)], size: usize, name: &str) -> Vec<Region> {
    let mut out: Vec<Region> = Vec::new();
    let mut start = 0;
    let data = |at: usize, len: usize| Region { name: format!("{name}_{at:x}"), at, len, base: at as u32, cpu: None, always: false };
    if pieces.is_empty() {
        return vec![data(0, size)];
    }
    // Code before the first instruction that ran is hardly ever far from it.
    let first = pieces[0].0.saturating_sub(0x100).max(pieces[0].0.saturating_sub(pieces[0].1 as usize));
    if first > 0 {
        out.push(data(0, first));
        start = first;
    }
    for (i, (place, base)) in pieces.iter().enumerate() {
        let end = pieces.get(i + 1).map_or(size, |next| next.0);
        let at = if i == 0 { start } else { *place };
        let base = base.wrapping_sub((place - at) as u32);
        out.push(Region { name: format!("{name}_{at:x}"), at, len: end - at, base, cpu: Some(0), always: false });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_known_for_what_it_is() {
        let rom = [1u8, 2, 3, 4, 5, 6];
        let mut origin = Origin::new(16);
        // One at a time, then four read before four written.
        origin.read(0, rom[0]);
        origin.write(8, rom[0]);
        (1..5).for_each(|i| origin.read(i, rom[i]));
        (1..5).for_each(|i| origin.write(8 + i, rom[i]));
        assert_eq!((origin.place(8, 5), origin.place(8, 6)), (Some(0), None));
        origin.read_copy(9, 2);
        origin.write(0, 2);
        origin.write(10, 9);
        assert_eq!((origin.place(0, 1), origin.place(10, 1)), (Some(1), None), "a copy of a copy, and what is no copy");
    }

    #[test]
    fn pieces_are_told_by_their_distance() {
        let mut trace = Trace::default();
        trace.start(0x100);
        (0..10).for_each(|i| trace.note(0x20 + i, 0x4000 + i as u32, 0));
        (0..10).for_each(|i| trace.note(0x80 + i, 0x200 + i as u32, 0));
        assert_eq!(trace.pieces(), [(0x20, 0x4000), (0x80, 0x200)]);
        let regions = regions(&trace.pieces(), 0x100, "cart");
        let told: Vec<_> = regions.iter().map(|r| (r.at, r.len, r.base)).collect();
        assert_eq!(told, [(0, 0x80, 0x3fe0), (0x80, 0x80, 0x200)]);
    }
}
