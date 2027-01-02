//! Whether two compilers made the same of the C of a `PlayStation 3` module's functions: each
//! function's code of either is run by itself, on the same arguments and the same memory, and
//! what it calls, what it leaves in memory, what it gives and the registers it must keep are
//! compared. That takes seconds where a boot of the firmware to the first picture that is wrong,
//! and a search for the function, take an hour.
//!
//! A call goes nowhere: it is noted, and gives numbers that are the same for either. Memory holds
//! the module where it has something, and numbers made of the address where it has not, many of
//! them addresses, so that a function gets some way in what it is given.
//!
//! The C says of registers it never set that they hold nothing, and then passes them on. So each
//! function runs twice, with other numbers in all it may not rely on and its stack elsewhere:
//! what differs between the two is no part of what it does, and is not compared.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use ra_asm_format::ps3::module::{LOAD, Module};
use ra_asm_platform::ps3::memory::{Memory, PAGE};
use ra_asm_platform::ps3::ppu::{Ppu, Stop};

/// Where a module linked at nothing is, and the numbers that are addresses.
const MODULE: u32 = 0x0100_0000;
const HEAP: u32 = 0x4000_0000;
/// The stack's highest address, far over what a function starts with.
const STACK: u32 = 0x7ff0_0000;
/// Where the function returns to.
const BACK: u32 = 0x0000_1000;
/// How much of a function is run: a loop over what it was given may have no end.
const STEPS: u64 = 30_000;
const CALLS: usize = 200;
/// How many pages of memory it may use: one that goes through more is in a loop like that too.
const PAGES: usize = 64;
/// The ways each function is run.
const SEEDS: u64 = 4;

/// The code of a function, and its calls by where they are and the address of whom.
pub(crate) struct Code<'a> {
    pub(crate) code: &'a [u8],
    pub(crate) calls: Vec<(usize, u32)>,
}

/// A module as it is in memory.
pub(crate) struct Place {
    parts: Vec<(u32, Vec<u8>)>,
    toc: u32,
    /// What is added to an address of the file, and where there is room for code.
    base: u32,
    room: u32,
}

impl Place {
    pub(crate) fn of(bytes: &[u8]) -> Result<Self> {
        let module = Module::read(bytes)?;
        let base = if module.relocatable { MODULE } else { 0 };
        let mut next = u64::from(base);
        let mut to = Vec::new();
        for segment in &module.segments {
            // The first is where its addresses say, which the functions' names are of.
            let at = if segment.kind != LOAD {
                0
            } else if module.relocatable && segment.flags & 1 == 0 {
                next
            } else {
                u64::from(base) + segment.address
            };
            if segment.kind == LOAD {
                next = next.max(at + segment.size).next_multiple_of(0x1_0000);
            }
            to.push(at);
        }
        let (memory, placed) = module.placed(bytes, &to)?;
        let toc = placed.contents(&memory).unwrap_or(0);
        // A program is linked as high as it likes: only the low word of an address is one.
        let parts = memory.parts().iter().map(|(at, bytes)| (*at as u32, bytes.clone())).collect();
        let code = module.segments.iter().zip(&to).filter(|(segment, _)| segment.kind == LOAD && segment.flags & 1 != 0);
        let end = code.map(|(segment, at)| at + segment.size).max().context("a module of no code")?;
        // Within a branch's reach of the code, and over whatever else is there.
        let room = (end.max(next) + 0x10_0000).next_multiple_of(0x1_0000) as u32;
        Ok(Self { parts, toc, base, room })
    }
}

fn mixed(value: u64) -> u64 {
    let value = (value ^ value >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let value = (value ^ value >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ value >> 31
}

fn noise(seed: u64, what: u64, which: u64) -> u64 {
    mixed(mixed(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ what).wrapping_add(which.wrapping_mul(0xd6e8_feb8_6659_fd93)))
}

/// A word as memory may hold it: an address, a small number, a fraction or anything.
fn word(noise: u64) -> u32 {
    match noise % 8 {
        0..=3 => HEAP + (noise >> 8 & 0xf_fff0) as u32,
        4 | 5 => (noise >> 8 & 7) as u32,
        6 => ((noise >> 8 & 0xff) as f32 / 16.0).to_bits(),
        _ => (noise >> 8) as u32,
    }
}

/// What a function did.
struct Run {
    end: End,
    /// Whom it called, and with what in the registers of arguments.
    calls: Vec<(u32, [u64; 8], [u64; 13])>,
    /// The vector registers a callee may look at, at each call and where it ended.
    vectors: Vec<[u128; 20]>,
    r3: u64,
    f1: u64,
    /// The pages it had of memory, but for its stack.
    pages: BTreeMap<u32, Box<[u8]>>,
    /// A register it must keep and did not.
    lost: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Returned,
    /// It was not done after all the steps there are.
    Long,
    /// It was about to make one call more than it may: by then all it did is in memory.
    Calls,
    Trap,
    /// It ran past its last instruction: the compiler knew that the call there never returns.
    Past,
    /// It used an address there is nothing at, as the last of all.
    Fault,
    Unknown(u32),
}

struct World<'a> {
    place: &'a Place,
    seed: u64,
    /// Which of two is in what a function may not rely on.
    fill: bool,
    stack: u32,
    steps: u64,
    /// The pages most functions use, made once.
    common: &'a HashMap<u32, Box<[u8]>>,
}

impl World<'_> {
    /// A page as it is before the function runs.
    fn page(&self, at: u32) -> Box<[u8]> {
        let mut page = vec![0u8; PAGE].into_boxed_slice();
        let of_stack = at >> 24 == STACK >> 24;
        for (n, bytes) in page.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let address = at + 4 * n as u32;
            // Over the stack pointer are the arguments in memory, by where they are from it.
            let number = match of_stack {
                true if address < self.stack => self.garbage(1, u64::from(self.stack - address)) as u32,
                true => word(noise(self.seed, 1, u64::from(address - self.stack))),
                false => word(noise(self.seed, 1, u64::from(address))),
            };
            *bytes = number.to_be_bytes();
        }
        for (start, bytes) in &self.place.parts {
            let (from, to) =
                (u64::from(at).max(u64::from(*start)), (u64::from(at) + PAGE as u64).min(u64::from(*start) + bytes.len() as u64));
            if from < to {
                let of = |base: u32| (from - u64::from(base)) as usize..(to - u64::from(base)) as usize;
                page[of(at)].copy_from_slice(&bytes[of(*start)]);
            }
        }
        page
    }

    /// Has the pages there that an access at an address may touch, and says whether one was not.
    fn need(&self, memory: &mut Memory, pages: &mut Vec<u32>, at: u32) -> bool {
        let before = pages.len();
        // The longest is of all the registers.
        for at in [at, at.saturating_add(127)] {
            if !memory.mapped(at) {
                let start = at & !(PAGE as u32 - 1);
                let made = self.common.get(&start).map_or_else(|| self.page(start), Clone::clone);
                memory.put(start, made);
                pages.push(start);
            }
        }
        pages.len() > before
    }

    /// A number a function may not rely on: no bit of it is the same in the other filling.
    fn garbage(&self, what: u64, which: u64) -> u64 {
        let number = noise(self.seed, 1000 + what, which);
        if self.fill { !number } else { number }
    }

    fn number(&self, what: u64, which: u64) -> f64 {
        (noise(self.seed, what, which) & 0xfff) as f64 / 64.0 - 16.0
    }

    /// What is in the registers after a call, or before the function: in those a call gives
    /// something in, the same for all; in the others that it may change, the filling.
    fn change(&self, ppu: &mut Ppu, call: u64) {
        let what = 100 + 2 * call;
        for r in 3..=10 {
            ppu.r[r] = u64::from(word(noise(self.seed, what, r as u64)));
        }
        for f in 1..=13 {
            ppu.f[f] = self.number(what, 40 + f as u64);
        }
        for v in 0..20 {
            let words: Vec<u8> = (0..4).flat_map(|n| (self.number(what, 100 + 4 * v as u64 + n) as f32).to_be_bytes()).collect();
            ppu.v[v].copy_from_slice(&words);
        }
        let garbage = |which: u64| self.garbage(what, which);
        for r in [0, 11, 12] {
            ppu.r[r] = garbage(r as u64);
        }
        ppu.f[0] = (garbage(32) & 0xffff) as f64;
        ppu.ctr = garbage(33);
        // The fields of conditions a function need not keep.
        ppu.cr = ppu.cr & 0x00ff_f000 | garbage(34) as u32 & 0xff00_0fff;
    }

    /// Runs a function until it has made `most` calls and is to make another.
    fn run(&self, memory: &mut Memory, function: &Code, most: usize) -> Run {
        let size = function.code.len() as u32;
        let start = self.place.room;
        let mut code = function.code.to_vec();
        for &(at, to) in &function.calls {
            let by = to.wrapping_add(self.place.base).wrapping_sub(start + at as u32);
            // The last call of all may be a branch, which the other returns from.
            let link = code[at + 3] & 1;
            code[at..at + 4].copy_from_slice(&(0x4800_0000 | by & 0x03ff_fffc | u32::from(link)).to_be_bytes());
        }
        memory.map(start, size.max(1));
        memory.write(start, &code);
        let mut ppu = Ppu::new();
        self.change(&mut ppu, 0);
        let kept = |which: u64| self.garbage(50, which);
        for r in 13..32 {
            ppu.r[r] = kept(r as u64);
        }
        for f in 14..32 {
            ppu.f[f] = (kept(40 + f as u64) & 0xffff) as f64;
        }
        for v in 20..32 {
            ppu.v[v] = u128::from(kept(100 + v as u64)).to_be_bytes();
        }
        ppu.cr = kept(200) as u32;
        ppu.r[1] = u64::from(self.stack);
        ppu.r[2] = u64::from(self.place.toc);
        ppu.lr = u64::from(BACK);
        ppu.pc = start;
        let (r, f, v, cr) = (ppu.r, ppu.f, ppu.v, ppu.cr);

        let (mut pages, mut calls, mut vectors) = (Vec::new(), Vec::new(), Vec::new());
        let of = |ppu: &Ppu| std::array::from_fn(|n| u128::from_be_bytes(ppu.v[n]));
        let said = self.steps > STEPS;
        let end = loop {
            if said && ppu.steps % 100_000 == 99_999 {
                println!("  at {:#x} after {} steps", ppu.pc - start, ppu.steps + 1);
            }
            if ppu.pc == BACK {
                break End::Returned;
            }
            if ppu.steps >= self.steps || pages.len() >= PAGES * if said { 16 } else { 1 } {
                break End::Long;
            }
            if ppu.pc == start + size {
                break End::Past;
            }
            if ppu.pc.wrapping_sub(start) >= size && calls.len() >= most {
                break End::Calls;
            }
            if ppu.pc.wrapping_sub(start) >= size {
                let mut arguments = [0; 8];
                arguments.copy_from_slice(&ppu.r[3..11]);
                calls.push((ppu.pc, arguments, std::array::from_fn(|n| ppu.f[n + 1].to_bits())));
                vectors.push(of(&ppu));
                // Whoever is called may keep what it likes in what its caller's frame has for it.
                let frame = ppu.r[1] as u32;
                for at in [8, 16].into_iter().chain((48..112).step_by(8)) {
                    self.need(memory, &mut pages, frame.wrapping_add(at));
                    memory.set_u64(frame.wrapping_add(at), self.garbage(60, u64::from(at)));
                }
                self.change(&mut ppu, calls.len() as u64);
                ppu.pc = ppu.lr as u32 & !3;
                continue;
            }
            match ppu.run(memory, 1) {
                Stop::Budget => {}
                Stop::Fault(at) => {
                    if !self.need(memory, &mut pages, at) {
                        break End::Fault;
                    }
                }
                Stop::Call => {
                    let mut arguments = [0; 8];
                    arguments.copy_from_slice(&ppu.r[3..11]);
                    calls.push((ppu.r[11] as u32, arguments, [0; 13]));
                    vectors.push(of(&ppu));
                    ppu.r[3] = noise(self.seed, 70, calls.len() as u64) & 1;
                }
                Stop::Trap => break End::Trap,
                Stop::Unknown(word) => break End::Unknown(word),
            }
        };
        if said {
            println!("  {end:?} at {:#x}, {} steps, {} calls, {} pages", ppu.pc.wrapping_sub(start), ppu.steps, calls.len(), pages.len());
        }
        vectors.push(of(&ppu));
        let mut lost = None;
        if end == End::Returned {
            let same = |a: f64, b: f64| a.to_bits() == b.to_bits();
            lost = ([1, 2].into_iter().chain(13..32).find(|&n| ppu.r[n] != r[n]).map(|n| format!("r{n}")))
                .or_else(|| (14..32).find(|&n| !same(ppu.f[n], f[n])).map(|n| format!("f{n}")))
                .or_else(|| (20..32).find(|&n| ppu.v[n] != v[n]).map(|n| format!("v{n}")))
                .or_else(|| (ppu.cr & 0x00ff_f000 != cr & 0x00ff_f000).then(|| "cr2 to cr4".to_owned()));
        }
        for at in (start..start + size.max(1)).step_by(PAGE).chain([start + size.max(1) - 1]) {
            memory.take(at);
        }
        let mut had = BTreeMap::new();
        for at in pages {
            if let Some(page) = memory.take(at)
                && at >> 24 != STACK >> 24
            {
                had.insert(at, page);
            }
        }
        Run { end, calls, vectors, r3: ppu.r[3], f1: ppu.f[1].to_bits(), pages: had, lost }
    }
}

/// How one function of two compilers differs: whether that is sure, and in what.
type Differs = Option<(bool, String)>;

/// What of two runs of one and two of the other differs, where the two of each agree.
fn differs(one: &[Run; 2], other: &[Run; 2], world: &World) -> Differs {
    let value = |of: &dyn Fn(&Run) -> u64| {
        let (a, b) = (of(&one[0]), of(&other[0]));
        (a == of(&one[1]) && b == of(&other[1]) && a != b).then_some((a, b))
    };
    let nothing = |a: u64, b: u64| f64::from_bits(a).is_nan() && f64::from_bits(b).is_nan();
    let mut soft = None;
    // No compiler touches a vector of itself: what is in one is as the C says.
    let vector = |n: usize| {
        (0..20).find(|&v| {
            let of = |run: &Run| run.vectors.get(n).map_or(0, |vectors| vectors[v]);
            let bits = !(of(&one[0]) ^ of(&one[1])) & !(of(&other[0]) ^ of(&other[1]));
            (of(&one[0]) ^ of(&other[0])) & bits != 0
        })
    };
    let count = [one, other].iter().flat_map(|runs| runs.iter()).map(|run| run.calls.len()).min().unwrap_or(0);
    for n in 0..count {
        if let Some((a, b)) = value(&|run| u64::from(run.calls[n].0)) {
            return Some((true, format!("call {n} is of {b:#x}, not {a:#x}")));
        }
        if one[0].calls[n].0 != one[1].calls[n].0 || other[0].calls[n].0 != other[1].calls[n].0 {
            return soft;
        }
        if let Some(v) = vector(n) {
            return Some((true, format!("call {n}, of {:#x}, has another v{v}", one[0].calls[n].0)));
        }
        for r in 0..8 {
            if let Some((a, b)) = value(&|run| run.calls[n].1[r]).filter(|_| soft.is_none()) {
                soft = Some((false, format!("call {n}, of {:#x}, has {b:#x} in r{}, not {a:#x}", one[0].calls[n].0, r + 3)));
            }
        }
        for f in 0..13 {
            if let Some((a, b)) = value(&|run| run.calls[n].2[f]).filter(|&(a, b)| soft.is_none() && !nothing(a, b)) {
                let (a, b) = (f64::from_bits(a), f64::from_bits(b));
                soft = Some((false, format!("call {n}, of {:#x}, has {b} in f{}, not {a}", one[0].calls[n].0, f + 1)));
            }
        }
    }
    if one[0].end != one[1].end || other[0].end != other[1].end {
        return soft;
    }
    if let Some(lost) = &other[0].lost {
        if one[0].lost.as_ref() != Some(lost) {
            return Some((true, format!("{lost} is not kept")));
        }
    }
    if [&one[0], &other[0]].iter().any(|run| matches!(run.end, End::Long | End::Past)) {
        return soft;
    }
    if one[0].end != other[0].end {
        return Some((true, format!("it ends by {:?}, not {:?}", other[0].end, one[0].end)));
    }
    if let Some((a, b)) = value(&|run| run.calls.len() as u64) {
        return Some((true, format!("it makes {b} calls, not {a}")));
    }
    // What was done before an end of another kind is in the order the compiler liked.
    if !matches!(one[0].end, End::Returned | End::Calls) {
        return soft;
    }
    for at in one[0].pages.keys().chain(other[0].pages.keys()) {
        let fresh = std::cell::OnceCell::new();
        let pages = [&one[0], &one[1], &other[0], &other[1]]
            .map(|run| run.pages.get(at).map_or_else(|| &**fresh.get_or_init(|| world.page(*at)), |page| &**page));
        if pages[0] == pages[2] {
            continue;
        }
        for (n, ((a, a2), (b, b2))) in pages[0].iter().zip(pages[1]).zip(pages[2].iter().zip(pages[3])).enumerate() {
            if a == a2 && b == b2 && a != b {
                let word = |page: &[u8]| page[n & !3..][..4].iter().fold(0u32, |word, &byte| word << 8 | u32::from(byte));
                return Some((true, format!("{:#x} holds {:#010x}, not {:#010x}", at + (n & !3) as u32, word(pages[2]), word(pages[0]))));
            }
        }
    }
    if one[0].end == End::Calls {
        return soft;
    }
    let ends = [&one[0], &one[1], &other[0], &other[1]].map(|run| run.calls.len());
    if let Some(v) = vector(ends[0]).filter(|_| ends.iter().all(|end| *end == ends[0])) {
        return Some((true, format!("it leaves another v{v}")));
    }
    if let Some((a, b)) = value(&|run| run.r3) {
        return Some((true, format!("it gives {b:#x}, not {a:#x}")));
    }
    if let Some((a, b)) = value(&|run| run.f1).filter(|&(a, b)| !nothing(a, b)) {
        soft = soft.or_else(|| Some((false, format!("it gives {} in f1, not {}", f64::from_bits(b), f64::from_bits(a)))));
    }
    soft
}

/// The functions both have that do other things, by name, with whether that is sure: an
/// argument may be what a register the C never set happens to hold. Where `only` names some, those
/// run for longer, and how each run went is printed.
pub(crate) fn compare(
    place: &Place,
    one: &HashMap<String, Code>,
    other: &HashMap<String, Code>,
    only: Option<&[String]>,
) -> Vec<(String, bool, String)> {
    let mut names: Vec<&String> =
        one.keys().filter(|name| other.contains_key(*name) && only.is_none_or(|only| only.contains(name))).collect();
    let steps = if only.is_some() { 100 * STEPS } else { STEPS };
    names.sort();
    let none = HashMap::new();
    let common: Vec<HashMap<u32, Box<[u8]>>> = (0..SEEDS)
        .map(|seed| {
            let world = World { place, seed, fill: false, stack: STACK, steps, common: &none };
            let of_module = place.parts.iter().flat_map(|(at, bytes)| (at & !0xffff..at + bytes.len() as u32).step_by(PAGE));
            of_module.chain((HEAP..HEAP + 0x10_0000).step_by(PAGE)).map(|at| (at, world.page(at))).collect()
        })
        .collect();
    let next = AtomicUsize::new(0);
    let work = || {
        let mut found = Vec::new();
        let mut memory = Memory::new();
        while let Some(&name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
            let mut soft = None;
            for seed in 0..SEEDS {
                let worlds = [0u32, 1].map(|n| World {
                    place,
                    seed,
                    fill: n != 0,
                    stack: STACK - 0x4000 - n * 0x1230,
                    steps,
                    common: &common[seed as usize],
                });
                let ran = |code: &Code, most: usize, memory: &mut Memory| worlds.each_ref().map(|world| world.run(memory, code, most));
                let (ours, theirs) = (&one[name], &other[name]);
                let (one, other) = (ran(ours, CALLS, &mut memory), ran(theirs, CALLS, &mut memory));
                // One that was not done is run again to the last call all came to.
                let runs = || one.iter().chain(&other);
                let least = runs().map(|run| run.calls.len()).min().unwrap_or(0);
                let (one, other) = if runs().any(|run| run.end == End::Long) && least > 1 {
                    (ran(ours, least - 1, &mut memory), ran(theirs, least - 1, &mut memory))
                } else {
                    (one, other)
                };
                match differs(&one, &other, &worlds[0]) {
                    Some((true, how)) => {
                        soft = Some((true, format!("{how} (way {seed})")));
                        break;
                    }
                    Some((false, how)) if soft.is_none() => soft = Some((false, format!("{how} (way {seed})"))),
                    _ => {}
                }
            }
            if let Some((sure, how)) = soft {
                found.push((name.clone(), sure, how));
            }
        }
        found
    };
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().saturating_sub(4).max(1));
    let mut found: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads.min(names.len())).map(|_| scope.spawn(work)).collect();
        threads.into_iter().flat_map(|thread| thread.join().expect("a check that panicked")).collect()
    });
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_be_bytes()).collect()
    }

    fn compared(one: &[u32], other: &[u32]) -> Vec<(String, bool, String)> {
        let place = Place { parts: vec![], toc: 0x0100_8000, base: MODULE, room: 0x0200_0000 };
        let (one, other) = (code(one), code(other));
        let only = |code| HashMap::from([("F_00000000".to_owned(), Code { code, calls: vec![] })]);
        compare(&place, &only(&one), &only(&other), None)
    }

    #[test]
    fn what_functions_leave_is_compared_and_what_they_never_set_is_not() {
        const BLR: u32 = 0x4e80_0020;
        // `addi r3,r4,1` by way of r0 or not, which is nobody's to rely on.
        let (direct, around) = ([0x3864_0001, BLR], [0x7c80_2378, 0x3804_0001, 0x7c03_0378, BLR]);
        assert!(compared(&direct, &around).is_empty());
        // `addi r3,r4,2` is another number.
        let found = compared(&direct, &[0x3864_0002, BLR]);
        assert!(found[0].1 && found[0].2.contains("it gives"), "{found:?}");
        // `mr r3,r0` and `mr r3,r11`: either gives what it never set.
        assert!(compared(&[0x7c03_0378, BLR], &[0x7d63_5b78, BLR]).is_empty());
        // `stw r4,0(r1)` under the stack is no one's; `stw r4,0(r2)` is.
        assert!(compared(&[BLR], &[0x9081_ff00, BLR]).is_empty());
        let found = compared(&[BLR], &[0x9082_0000, BLR]);
        assert!(found[0].1 && found[0].2.contains("holds"), "{found:?}");
        // `li r14,0`, which a function keeps for its caller.
        let found = compared(&[BLR], &[0x39c0_0000, BLR]);
        assert!(found[0].1 && found[0].2.contains("r14 is not kept"), "{found:?}");
    }
}
