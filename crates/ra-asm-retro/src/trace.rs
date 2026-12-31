//! What a run of a ROM in its machine says of its code: which bytes were instructions, at what
//! addresses, and where the jumps went that the bytes alone do not tell.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::code::{Flow, Program, Region, Seen};

/// Kept by a machine while it runs, once [`Trace::start`] was called.
#[derive(Debug, Clone, Default)]
pub struct Trace {
    /// For each byte of the ROM the address and the mode it was run at, and that it was.
    ran: Vec<u64>,
    went: HashSet<(u32, u32)>,
    /// Where the last instruction was, and the place that follows if it is not a jump.
    last: Option<u32>,
    /// The instructions that ran outside the ROM: the address and the bytes there, with the mode.
    pub outside: HashMap<(u32, [u8; 8]), u8>,
}

const RAN: u64 = 1 << 63;

impl Trace {
    pub fn start(&mut self, size: usize) {
        self.ran = vec![0; size];
        self.went.clear();
        self.outside.clear();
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

    /// An instruction outside the ROM is about to run.
    pub fn note_outside(&mut self, address: u32, bytes: [u8; 8], mode: u8) {
        self.last = None;
        // A program that is written over and over would fill the memory.
        if self.outside.len() < 1 << 18 {
            self.outside.insert((address, bytes), mode);
        }
    }

    /// An interrupt was taken: what runs next is not where the last instruction went.
    pub fn cut(&mut self) {
        self.last = None;
    }

    /// Whether the byte of the ROM started an instruction.
    pub fn has(&self, place: usize) -> bool {
        self.ran.get(place).is_some_and(|r| r & RAN != 0)
    }

    /// The address most of a part of the ROM ran at, for its first byte.
    pub fn base(&self, at: usize, len: usize) -> Option<u32> {
        let mut votes: BTreeMap<u32, usize> = BTreeMap::new();
        for (i, slot) in self.ran.get(at..at + len)?.iter().enumerate().filter(|(_, s)| **s & RAN != 0) {
            *votes.entry((*slot as u32).wrapping_sub(i as u32)).or_default() += 1;
        }
        votes.into_iter().max_by_key(|(_, n)| *n).map(|(base, _)| base)
    }

    /// Finds the instructions that ran outside the ROM in it: programs that are copied before they
    /// run. Gives the parts of the ROM with the address of their first byte.
    pub fn copied(&self, rom: &[u8], least: usize) -> Vec<(usize, usize, u32)> {
        // The bytes at each address that something ran at, as far as they are known, in runs.
        let mut runs: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut notes: Vec<(u32, [u8; 8])> = self.outside.keys().copied().collect();
        notes.sort_unstable();
        let mut open: Vec<(u32, Vec<u8>)> = Vec::new();
        for (address, bytes) in notes {
            // On at the end of a run that has the same bytes where the two overlap.
            open.retain(|(start, run)| {
                let more = address <= start + run.len() as u32;
                if !more {
                    runs.push((*start, run.clone()));
                }
                more
            });
            let fits = open.iter_mut().find(|(start, run)| {
                let from = (address - *start) as usize;
                let both = run.len().saturating_sub(from).min(8);
                run[from.min(run.len())..].iter().take(both).eq(bytes.iter().take(both))
            });
            match fits {
                Some((start, run)) => {
                    let have = run.len() - (address - *start) as usize;
                    run.extend(bytes.iter().skip(have));
                }
                None => open.push((address, bytes.to_vec())),
            }
        }
        runs.extend(open);
        let mut index: HashMap<[u8; 6], Vec<u32>> = HashMap::new();
        for (i, window) in rom.windows(6).enumerate() {
            let window: [u8; 6] = window.try_into().unwrap_or_default();
            if window.iter().any(|b| *b != window[0]) {
                let all = index.entry(window).or_default();
                if all.len() < 64 {
                    all.push(i as u32);
                }
            }
        }
        // Votes for how far from its place in the ROM something ran, by the bytes that agree.
        let mut found: Vec<(usize, usize, u32)> = Vec::new();
        for (address, run) in &runs {
            let mut at = 0;
            while at + 6 <= run.len() {
                let key: [u8; 6] = run[at..at + 6].try_into().unwrap_or_default();
                let best = index
                    .get(&key)
                    .into_iter()
                    .flatten()
                    .map(|place| {
                        let place = *place as usize;
                        (run[at..].iter().zip(&rom[place..]).take_while(|(a, b)| a == b).count(), place)
                    })
                    .max_by_key(|(len, _)| *len);
                match best.filter(|(len, _)| *len >= least) {
                    Some((len, place)) => {
                        found.push((place, len, address + at as u32));
                        at += len;
                    }
                    None => at += 1,
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    /// What was seen, for a program whose regions are settled. `extra` are instructions that ran
    /// outside the ROM and are known to be at a place in it, with their modes.
    pub fn seen(&self, program: &Program, extra: &[(usize, u8)]) -> Seen {
        let mut seen = Seen::default();
        for (place, slot) in self.ran.iter().enumerate().filter(|(_, s)| **s & RAN != 0) {
            seen.ran.insert(place, (*slot >> 32) as u8 & 0x7f);
        }
        seen.ran.extend(extra.iter().copied());
        let read = |place: usize| {
            let region = &program.regions[program.region(place)];
            let table = program.cpus[region.cpu?];
            let bytes = &program.rom[place..(place + 24).min(region.at + region.len)];
            Some((region, table.isa.read(bytes, region.address(place), *seen.ran.get(&place)?, 0)?))
        };
        // The places calls come back to.
        let after: HashSet<usize> =
            seen.ran.keys().filter_map(|at| read(*at).filter(|(_, i)| i.flow == Flow::Call).map(|(_, i)| at + i.len)).collect();
        let mut went: BTreeMap<usize, std::collections::BTreeSet<usize>> = BTreeMap::new();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copied_program_is_found() {
        let rom: Vec<u8> = (0..200u32).map(|i| (i * i % 251) as u8).collect();
        let mut trace = Trace::default();
        trace.start(rom.len());
        for i in 0..5usize {
            trace.note_outside(0xc000 + i as u32 * 4, rom[40 + i * 4..48 + i * 4].try_into().unwrap(), 0);
        }
        assert_eq!(trace.copied(&rom, 16), [(40, 24, 0xc000)]);
    }
}
