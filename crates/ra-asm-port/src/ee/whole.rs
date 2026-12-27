//! A `PlayStation 2` boot ROM as a program of this machine: the functions of all the ROM's programs,
//! of both processors, compiled into one executable, which runs them on the whole machine.
//!
//! The ROM has its programs packed or to be relocated, so what they are is read where the console
//! has them: the ROM is run once, and at each frame the functions at the addresses it came to are
//! read from memory, with those they call, and those between them that nothing named. Each is
//! valid in the executable for as long as the memory holds the words it was read from. What is in
//! none of them (a disc's programs) the executable compiles as it meets it.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsString, c_char, c_int};
use std::path::Path;

use anyhow::Context as _;
use ra_asm_lift::ee::Lifts;
use ra_asm_lift::port::Build;
use ra_asm_pe::ps2_rom::Ps2Rom;
use ra_asm_platform::meter;
use ra_asm_platform::ps2::card::Card;
use ra_asm_platform::ps2::ee::Ee;
use ra_asm_platform::ps2::iop::Iop;
use ra_asm_platform::ps2::machine::Machine;
use ra_asm_platform::ps2::native::{Around, Compiled, Compiler, End, PADDING, Processor, Region, beyond};
use ra_asm_platform::ps2::vu::native::{Code, Made};

use super::vectors::{self, Programs};
use super::{Beside, Record, read};

/// The most instructions compiled together, and the parts lifted at a time.
const PART: usize = 12_000;
/// The farthest apart two functions of a program are.
const APART: u32 = 0x1000;

/// The functions found in the memory of a run, each version of what an address held once.
#[derive(Default)]
struct Functions {
    all: Vec<Region>,
    /// By an address it may be entered at, the functions, and by each word's address those with it.
    at: HashMap<u32, Vec<usize>>,
    over: HashMap<u32, Vec<usize>>,
    /// The addresses calls name.
    called: HashSet<u32>,
    /// The addresses its tables may name.
    pointed: HashSet<u32>,
    /// Of the memory as it is now: whether it holds a function, and the addresses gone over.
    held: HashMap<usize, bool>,
    seen: HashSet<u32>,
    back: HashSet<u32>,
}

impl Functions {
    /// Has what is known of the memory forgotten, which has changed.
    fn changed(&mut self) {
        self.held.clear();
        self.seen.clear();
        self.back.clear();
    }

    fn holds(&mut self, n: usize, word: &mut impl FnMut(u32) -> Option<u32>) -> bool {
        let region = &self.all[n];
        *self
            .held
            .entry(n)
            .or_insert_with(|| region.blocks.iter().all(|b| b.words.iter().zip((b.start..).step_by(4)).all(|(&w, at)| word(at) == Some(w))))
    }

    /// Whether a function that may be entered at `entry` is there whenever `words` are: they are all
    /// it has, or the memory has the rest of it `now`, as it has them.
    fn has(&mut self, entry: u32, words: &HashMap<u32, u32>, mut now: Option<&mut dyn FnMut(u32) -> Option<u32>>) -> bool {
        for n in self.at.get(&entry).cloned().unwrap_or_default() {
            let region = &self.all[n];
            let mut of = region.blocks.iter().flat_map(|b| b.words.iter().zip((b.start..).step_by(4)));
            let whole = now.is_some();
            let same = of.all(|(word, at)| words.get(&at).map_or(whole, |w| w == word));
            if region.entries.contains(&entry) && same && now.as_mut().is_none_or(|word| self.holds(n, word)) {
                return true;
            }
        }
        false
    }

    /// Whether the memory has a function with `at` as one of its words.
    fn covers(&mut self, at: u32, word: &mut impl FnMut(u32) -> Option<u32>) -> bool {
        let over = self.over.get(&at).cloned().unwrap_or_default();
        over.into_iter().any(|n| self.holds(n, word))
    }

    fn add(&mut self, region: Region) {
        let n = self.all.len();
        for &entry in &region.entries {
            self.at.entry(entry).or_default().push(n);
        }
        // One that starts with an instruction of the interpreter's is not entered at its start.
        if !region.entries.contains(&region.entry) {
            self.at.entry(region.entry).or_default().push(n);
        }
        for block in &region.blocks {
            for at in (block.start..).step_by(4).take(block.words.len()) {
                self.over.entry(at).or_default().push(n);
            }
            // The interpreter's instructions in it are the function's as well.
            if let End::Leaves(at) = block.end {
                self.over.entry(at).or_default().push(n);
            }
        }
        // It was read from the memory as it is.
        self.held.insert(n, true);
        self.all.push(region);
    }

    /// The functions the run came to at `seeds`, and all they call, as far as they name it.
    fn grow(&mut self, of: Processor, mut seeds: Vec<u32>, word: &mut impl FnMut(u32) -> Option<u32>) -> usize {
        let before = self.all.len();
        // From the first address up: the run comes to the middle of a function too.
        seeds.sort_unstable();
        for seed in seeds {
            if self.covers(seed, word) {
                continue;
            }
            let around = Around { others: &self.called, cuts: &self.pointed, ..Around::none() };
            if let Some(region) = Region::within(of, seed, &around, &mut *word) {
                let calls = region.calls();
                self.add(region);
                self.call(of, calls, word);
            }
        }
        self.all.len() - before
    }

    /// The functions calls name, where the memory has any: a call read from what is no code names
    /// anything.
    fn call(&mut self, of: Processor, mut left: Vec<u32>, word: &mut impl FnMut(u32) -> Option<u32>) {
        self.called.extend(&left);
        while let Some(at) = left.pop() {
            let there = self.at.get(&at).cloned().unwrap_or_default();
            if there.into_iter().any(|n| self.holds(n, word)) {
                continue;
            }
            let around = Around { others: &self.called, cuts: &self.pointed, ..Around::none() };
            let Some(region) = Region::within(of, at, &around, &mut *word).filter(|r| sound(r, &|_| false, word)) else { continue };
            let calls = region.calls();
            self.called.extend(&calls);
            left.extend(calls);
            self.add(region);
        }
    }

    /// The functions nothing named: those that start in the gaps between the others of a program.
    /// `program` gives the bounds of the one an address is in, where they are known.
    fn fill(
        &mut self,
        of: Processor,
        near: &[u32],
        program: impl Fn(u32) -> Option<std::ops::Range<u32>>,
        word: &mut impl FnMut(u32) -> Option<u32>,
    ) {
        for n in 0..self.all.len() {
            self.holds(n, word);
        }
        for &from in near {
            let bounds = program(from);
            let inside = |at: u32| bounds.as_ref().is_none_or(|bounds| bounds.contains(&at));
            // Back to where the program starts, and from there on: a function read from its middle
            // would be there again with each instruction before it.
            let (mut first, mut at, mut empty) = (from & !3, from & !3, 0);
            while empty < APART && inside(at) && word(at).is_some() && self.back.insert(at) {
                (first, empty) = if self.covers(at, word) { (at, 0) } else { (first, empty + 4) };
                at = at.wrapping_sub(4);
            }
            for start in [at.wrapping_add(4), first, from & !3] {
                self.forward(of, start, inside, word);
            }
        }
    }

    fn forward(&mut self, of: Processor, mut at: u32, inside: impl Fn(u32) -> bool, word: &mut impl FnMut(u32) -> Option<u32>) {
        let (mut empty, mut doubtful) = (0, Vec::new());
        while empty < APART && inside(at) && self.seen.insert(at) {
            let Some(now) = word(at) else { break };
            let here = at;
            at = at.wrapping_add(4);
            if self.covers(here, word) {
                empty = 0;
                continue;
            }
            empty += 4;
            if now == 0 || now == PADDING || !(self.pointed.contains(&here) || after_end(here, word)) {
                continue;
            }
            if self.rest(of, here, word) {
                empty = 0;
            } else {
                doubtful.push(here);
            }
        }
        // One may go on in another that was found after it.
        loop {
            let before = doubtful.len();
            doubtful.retain(|&at| !self.covers(at, word) && !self.rest(of, at, word));
            if doubtful.len() == before {
                break;
            }
        }
    }

    /// Adds what goes on at `at` that no function has: one of its own, or a case of another, which
    /// a table has the address of. It ends where there is code already.
    fn rest(&mut self, of: Processor, at: u32, word: &mut impl FnMut(u32) -> Option<u32>) -> bool {
        // Another program's, which the memory has no more, is none.
        let there = |at: u32| self.at.get(&at).is_some_and(|all| all.iter().any(|n| self.held.get(n) == Some(&true)));
        let around = Around { others: &self.called, cuts: &self.pointed, stops: &there, ..Around::none() };
        let Some(region) = Region::within(of, at, &around, &mut *word).filter(|r| sound(r, &there, word)) else { return false };
        let calls = region.calls();
        self.add(region);
        self.call(of, calls, word);
        true
    }

    /// Notes what of `memory` may be the address of code: words next to others that may, as those
    /// of a table are.
    fn point(&mut self, memory: &[u8]) {
        let words = memory.as_chunks::<4>().0;
        let code = |n: usize| {
            let at = words.get(n).map_or(0, |word| u32::from_le_bytes(*word));
            (at & 3 == 0 && (0x1_0000..memory.len() as u32).contains(&(at & 0x1fff_ffff)) && matches!(at >> 28, 0 | 1 | 8 | 9))
                .then_some(at)
        };
        self.pointed.clear();
        for n in 0..words.len() {
            if let Some(at) = code(n)
                && [n.wrapping_sub(2), n.wrapping_sub(1), n + 1, n + 2].into_iter().any(|near| code(near).is_some())
            {
                self.pointed.insert(at);
            }
        }
    }
}

/// Whether the code before `at` ends there: a jump or a branch always taken with its slot, and
/// what fills the room after it.
fn after_end(at: u32, word: &mut impl FnMut(u32) -> Option<u32>) -> bool {
    let ends = |word: Option<u32>| {
        word.is_some_and(|w| match w >> 26 {
            0 => w & 0x3f == 8,
            2 => true,
            4 => w >> 21 & 31 == w >> 16 & 31,
            16 => w == 0x4200_0018,
            _ => false,
        })
    };
    let mut before = at.wrapping_sub(4);
    for _ in 0..16 {
        match word(before) {
            Some(PADDING) => return true,
            Some(0) if !ends(word(before.wrapping_sub(4))) => before = before.wrapping_sub(4),
            _ => break,
        }
    }
    ends(word(before)) || ends(word(before.wrapping_sub(4)))
}

/// Whether a region read where nothing named it is a function: it returns, and none of its ways
/// ends at a word that is no instruction. It may go on in code that is `there`.
fn sound(region: &Region, there: &dyn Fn(u32) -> bool, word: &mut impl FnMut(u32) -> Option<u32>) -> bool {
    let known = |end: End, word: &mut dyn FnMut(u32) -> Option<u32>| match end {
        // Behind a call that does not return is what fills the room.
        End::Leaves(at) => {
            there(at) || word(at).is_some_and(|w| matches!(w, 0x4200_0018 | 0x03e0_0008 | PADDING) || !beyond(w, at).is_empty())
        }
        _ => true,
    };
    region.blocks.iter().any(|b| match b.end {
        End::Register | End::Jump(_) => true,
        End::Leaves(at) => there(at) || matches!(word(at), Some(0x03e0_0008 | 0x4200_0018)),
        End::Branch { taken, after } => there(taken) || there(after),
        _ => false,
    }) && region.blocks.iter().all(|b| known(b.end, word))
}

/// The addresses a run came to often, and the code it had from there.
type Hot = std::rc::Rc<std::cell::RefCell<Vec<(u32, Vec<(u32, Vec<u32>)>)>>>;

/// The compiler of the run that finds the functions, which notes what is asked of it, now or in a
/// run before.
struct Noting {
    hot: Hot,
    beside: Beside,
    /// What an earlier run asked for has been noted.
    noted: bool,
}

impl Compiler for Noting {
    fn ask(&mut self, region: Region) {
        self.hot.borrow_mut().push((region.entry, region.ranges()));
        self.beside.ask(region);
    }

    fn done(&mut self) -> Vec<Compiled> {
        let done = self.beside.done();
        if !std::mem::replace(&mut self.noted, true) {
            let all = done.iter().flat_map(|c| c.entries.iter().map(|&entry| (entry, c.ranges.clone())));
            self.hot.borrow_mut().extend(all);
        }
        done
    }
}

/// What an executable is built from: a ROM, the disc in its tray, and the run that finds the
/// programs of both.
pub struct Source<'a> {
    pub rom: &'a [u8],
    pub disc: Option<&'a Path>,
    pub frames: u64,
    /// The buttons held on the first pad, each from a frame.
    pub press: &'a [(u64, u16)],
}

/// Runs the source and gives the functions of the main processor and of the other. The run's own
/// code is compiled into `cache`, with the vector units' programs, and its memory card is there.
fn gather(source: &Source, cache: &Path) -> anyhow::Result<[Functions; 2]> {
    let (rom, frames, press) = (source.rom.to_vec(), source.frames, source.press);
    let files: Vec<std::ops::Range<u32>> =
        Ps2Rom::parse(rom.clone())?.files.iter().map(|f| f.offset as u32..(f.offset + f.size) as u32).collect();
    // In the ROM a program ends where its file does.
    let program = |at: u32| {
        let start = 0x1fc0_0000;
        let offset = (at & 0x1fff_ffff).checked_sub(start)?;
        let file = files.iter().find(|f| f.contains(&offset))?;
        let base = at - offset;
        Some(base + file.start..base + file.end)
    };
    let mut machine = Machine::new(rom);
    let [main, drivers] = Beside::new(cache)?;
    let hot = [Hot::default(), Hot::default()];
    machine.compile_with(Box::new(Noting { hot: hot[0].clone(), beside: main, noted: false }));
    machine.compile_drivers_with(Box::new(Noting { hot: hot[1].clone(), beside: drivers, noted: false }));
    machine.compile_programs_with(Programs::both(cache)?);
    machine.note();
    plug(&mut machine);
    if let Some(disc) = source.disc {
        insert(&mut machine, disc)?;
        machine.hardware.drivers.sio2.cards[0] = Some(Card::open(&cache.join("card0.ps2"))?);
    }
    let mut found = [Functions::default(), Functions::default()];
    let mut left = [Vec::new(), Vec::new()];
    for frame in 1..=frames {
        hold(&mut machine, press, frame);
        machine.frame();
        for (((of, found), hot), left) in [Processor::Main, Processor::Io].into_iter().zip(&mut found).zip(&hot).zip(&mut left) {
            let met = machine.met(of);
            found.changed();
            // What is inside a function that is there needs none of its own.
            let new: Vec<u32> = met.into_iter().filter(|&at| !found.covers(at, &mut |at| machine.code(of, at))).collect();
            if !new.is_empty() {
                found.point(if of == Processor::Main { machine.hardware.memory_of_ee() } else { &machine.hardware.drivers.ram });
            }
            let mut word = |at: u32| machine.code(of, at);
            if found.grow(of, new.clone(), &mut word) > 0 {
                found.fill(of, &new, program, &mut word);
            }
            // Most of what was asked for is in a function that is there now.
            for (entry, ranges) in hot.take() {
                if !found.has(entry, &by_address(&ranges), Some(&mut word)) {
                    left.push((entry, ranges));
                }
            }
        }
        if frame % 25 == 0 {
            println!("frame {frame}: {} and {} functions", found[0].all.len(), found[1].all.len());
        }
    }
    // The memory at the end of a frame is not all a frame had: a loader links a module's calls
    // after its first functions ran, and an interrupt goes back into the middle of a block. What
    // the run had compiled is there as it was then.
    for ((of, found), left) in [Processor::Main, Processor::Io].into_iter().zip(&mut found).zip(left) {
        let mut pieces = 0;
        for (entry, ranges) in left {
            let words = by_address(&ranges);
            if !found.has(entry, &words, None)
                && let Some(region) = Region::within(of, entry, &Around::none(), |at| words.get(&at).copied())
            {
                pieces += 1;
                found.add(region);
            }
        }
        println!("{pieces} pieces of code as they ran");
    }
    Ok(found)
}

fn by_address(ranges: &[(u32, Vec<u32>)]) -> HashMap<u32, u32> {
    ranges.iter().flat_map(|(start, words)| (*start..).step_by(4).zip(words.iter().copied())).collect()
}

/// Builds `source` into `out`, as `<name>.exe`.
pub fn build(source: &Source, out: &Path, name: &str, library: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(out).with_context(|| format!("cannot make {}", out.display()))?;
    let run = out.join("run");
    let found = gather(source, &run)?;
    let mut parts: Vec<(usize, Vec<Region>)> = Vec::new();
    for (of, found) in found.into_iter().enumerate() {
        let count = found.all.len();
        let words: usize = found.all.iter().flat_map(|r| &r.blocks).map(|b| b.words.len()).sum();
        println!("{}: {count} functions, {words} instructions", ["main processor", "I/O processor"][of]);
        let mut open: Vec<(usize, HashSet<u32>, Vec<Region>)> = Vec::new();
        for region in found.all {
            let size: usize = region.blocks.iter().map(|b| b.words.len()).sum();
            // No two of a part are at one address.
            match open.iter_mut().find(|(held, at, _)| held + size <= PART && !at.contains(&region.entry)) {
                Some((held, at, regions)) => {
                    *held += size;
                    at.insert(region.entry);
                    regions.push(region);
                }
                None => open.push((size, HashSet::from([region.entry]), vec![region])),
            }
        }
        parts.extend(open.into_iter().map(|(_, _, regions)| (of, regions)));
    }
    let mut sources = Vec::new();
    let mut lifts = [Lifts::new(Ee::OFFSETS)?, Lifts::new(Iop::OFFSETS)?];
    for (n, (of, regions)) in parts.iter().enumerate() {
        let source = lifts[*of].compile_part(regions, n)?;
        for (extension, text) in [("ll", &source.ll), ("c", &source.c)] {
            let file = format!("part{n}.{extension}");
            std::fs::write(out.join(&file), text)?;
            sources.push(file);
        }
    }
    let mut programs = Vec::new();
    for unit in 0..2 {
        for (c, record) in vectors::left(&run, unit)? {
            // Each has its function by one name.
            let file = format!("vector{}.c", programs.len());
            std::fs::write(out.join(&file), format!("#define ra_vu ra_vu_{}\n{c}", programs.len()))?;
            sources.push(file);
            programs.push((unit, record));
        }
    }
    println!("vector units: {} programs", programs.len());
    std::fs::write(out.join("rom.bin"), source.rom)?;
    let disc = source.disc.map(std::path::absolute).transpose()?;
    let parts_of: Vec<usize> = parts.iter().map(|(of, _)| *of).collect();
    std::fs::write(out.join("main.c"), main_c(&parts_of, &programs, disc.as_deref()))?;
    sources.push("main.c".to_owned());
    let (dll, import) = ("ra_asm_port.dll", "ra_asm_port.dll.lib");
    for file in [dll, import] {
        std::fs::copy(library.join(file), out.join(file)).with_context(|| format!("cannot copy {file} from {}", library.display()))?;
    }
    println!("compiling {} parts", parts.len());
    let build = Build {
        dir: out,
        sources,
        libraries: vec![OsString::from(import)],
        output: format!("{name}.exe"),
        dll: false,
        behind: false,
        compiled: &|_| (),
    };
    build.run()
}

fn main_c(parts: &[usize], programs: &[(usize, Vec<u32>)], disc: Option<&Path>) -> String {
    let mut out = String::from(
        "// Generated by ras: a PlayStation 2 boot ROM as a program.\n#include <stdint.h>\ntypedef struct ra_ee ra_ee_t;\n\
         typedef struct ra_vector { void (*code)(void *); const uint32_t *record; uint64_t size; uint64_t unit; } ra_vector_t;\n\
         typedef struct ra_ps2 { const unsigned char *rom; uint64_t size; const ra_ee_t *const *parts[2]; uint64_t counts[2];\n    \
         const ra_vector_t *vectors; uint64_t vector_count; const char *disc; } ra_ps2_t;\n\
         int ra_ps2_main(const ra_ps2_t *, int, char **);\nstatic const unsigned char rom[] = {\n#embed \"rom.bin\"\n};\n",
    );
    for (n, (_, record)) in programs.iter().enumerate() {
        let words: Vec<String> = record.iter().map(|word| format!("{word:#x}")).collect();
        out.push_str(&format!("extern void ra_vu_{n}(void *);\nstatic const uint32_t record_{n}[] = {{ {} }};\n", words.join(", ")));
    }
    out.push_str("static const ra_vector_t vectors[] = {\n");
    for (n, (unit, record)) in programs.iter().enumerate() {
        out.push_str(&format!("    {{ ra_vu_{n}, record_{n}, {}, {unit} }},\n", record.len()));
    }
    out.push_str("    { 0, 0, 0, 0 }\n};\n");
    let disc = disc.map_or_else(|| "0".to_owned(), |disc| format!("\"{}\"", disc.display().to_string().replace('\\', "/")));
    for n in 0..parts.len() {
        out.push_str(&format!("extern const ra_ee_t ra{n}_ee;\n"));
    }
    for of in 0..2 {
        out.push_str(&format!("static const ra_ee_t *const parts_{of}[] = {{ "));
        for (n, _) in parts.iter().enumerate().filter(|(_, part)| **part == of) {
            out.push_str(&format!("&ra{n}_ee, "));
        }
        out.push_str("0 };\n");
    }
    let count = |of: usize| parts.iter().filter(|part| **part == of).count();
    out.push_str(&format!(
        "int main(int argc, char **argv) {{\n    const ra_ps2_t ps2 = {{ rom, sizeof rom, {{ parts_0, parts_1 }}, {{ {}, {} }}, vectors, {}, {disc} }};\n    \
         return ra_ps2_main(&ps2, argc, argv);\n}}\n",
        count(0),
        count(1),
        programs.len()
    ));
    out
}

// region The run of the executable

/// What the executable gives the run.
#[repr(C)]
pub struct Program {
    rom: *const u8,
    size: u64,
    parts: [*const *const Record; 2],
    counts: [u64; 2],
    vectors: *const VectorProgram,
    vector_count: u64,
    /// The disc it was built from, or null.
    disc: *const c_char,
}

#[repr(C)]
struct VectorProgram {
    code: Code,
    record: *const u32,
    size: u64,
    unit: u64,
}

/// What the executable holds, read.
struct Held {
    rom: Vec<u8>,
    code: [Vec<Compiled>; 2],
    programs: [Vec<Made>; 2],
    disc: Option<String>,
}

/// The code of the executable, with a compiler beside the run for what is in none of it.
struct Built {
    kept: Vec<Compiled>,
    beside: Beside,
}

impl Compiler for Built {
    fn ask(&mut self, region: Region) {
        println!("not in the executable: the code at {:#x}, {} blocks", region.entry, region.blocks.len());
        self.beside.ask(region);
    }

    fn done(&mut self) -> Vec<Compiled> {
        let mut done = std::mem::take(&mut self.kept);
        done.extend(self.beside.done());
        done
    }
}

/// The `main` of a ROM's executable: `NAME [DISC | --headless FRAMES [PICTURE EVERY]]`.
///
/// # Safety
/// `program` is what the executable's C has, and `argv` the `argc` arguments of its `main`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ra_ps2_main(program: *const Program, argc: c_int, argv: *const *const c_char) -> c_int {
    // SAFETY: by the function's own contract.
    let started = unsafe {
        let args: Vec<String> =
            (1..argc.max(1) as usize).map(|n| std::ffi::CStr::from_ptr(*argv.add(n)).to_string_lossy().into_owned()).collect();
        let program = &*program;
        let rom = std::slice::from_raw_parts(program.rom, program.size as usize).to_vec();
        let mut kept = [Vec::new(), Vec::new()];
        let mut read_all = || {
            for (of, kept) in kept.iter_mut().enumerate() {
                for &record in std::slice::from_raw_parts(program.parts[of], program.counts[of] as usize) {
                    kept.extend(read(&*record)?);
                }
            }
            anyhow::Ok(())
        };
        let mut programs = [Vec::new(), Vec::new()];
        for vector in std::slice::from_raw_parts(program.vectors, program.vector_count as usize) {
            let record = std::slice::from_raw_parts(vector.record, vector.size as usize);
            programs[vector.unit as usize & 1].extend(vectors::made(record, vector.code));
        }
        let disc = (!program.disc.is_null()).then(|| std::ffi::CStr::from_ptr(program.disc).to_string_lossy().into_owned());
        read_all().map(|()| (Held { rom, code: kept, programs, disc }, args))
    };
    match started.and_then(|(held, args)| run(held, &args)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("ra: {error:#}");
            1
        }
    }
}

/// Where the disc at `built` is now: there still, or under its name next to `beside`, for an
/// executable that was moved along with it.
fn moved(built: &str, beside: &Path) -> String {
    let here = Path::new(built).file_name().map(|name| beside.with_file_name(name));
    match here {
        Some(here) if !Path::new(built).is_file() && here.is_file() => here.to_string_lossy().into_owned(),
        _ => built.to_owned(),
    }
}

/// Has the host's graphics processor draw where `PS2_RENDERER` is `vulkan`, and in a window unless
/// it is `software`; the software renderer does otherwise, and where there is none that can.
/// `PS2_SCALE` says how many pixels its picture has for each of the console's across and down.
fn accelerate(machine: &mut Machine, shown: bool) {
    let asked = std::env::var("PS2_RENDERER").unwrap_or_default();
    if asked == "vulkan" || shown && asked != "software" {
        let scale = std::env::var(ra_asm_platform::ps2::SCALE).ok().and_then(|scale| scale.trim().parse().ok());
        match machine.hardware.gs.accelerate(scale.unwrap_or(if shown { 2 } else { 1 })) {
            Ok(name) => println!("drawn by {name}"),
            Err(why) => eprintln!("drawn in software: {why}"),
        }
    }
}

fn run(held: Held, args: &[String]) -> anyhow::Result<()> {
    let Held { rom, code: kept, programs, disc } = held;
    let headless = args.first().is_some_and(|a| a == "--headless");
    ra_asm_platform::thread::ahead();
    let cache = std::env::current_exe()?.with_file_name("cache");
    let beside = if headless { Beside::new(&cache)? } else { Beside::shown(&cache)? };
    let mut machine = Machine::new(rom);
    let [main, drivers] = beside;
    let [of_main, of_drivers] = kept;
    machine.compile_with(Box::new(Built { kept: of_main, beside: main }));
    machine.compile_drivers_with(Box::new(Built { kept: of_drivers, beside: drivers }));
    machine.compile_programs_with(Programs::beside(&cache, programs)?);
    plug(&mut machine);
    // An export has its disc as a folder beside it.
    let folder = std::env::current_exe()?.with_file_name(ra_asm_lift::port::DATA);
    let disc = if folder.is_dir() {
        Some(folder.join(ra_asm_platform::extract::MAP)).filter(|map| map.is_file()).map(|map| map.to_string_lossy().into_owned())
    } else {
        disc.map(|disc| moved(&disc, &folder))
    };
    if !headless {
        load(&mut machine, args.first().or(disc.as_ref()).map(Path::new))?;
        return play(&mut machine);
    }
    accelerate(&mut machine, false);
    if let Some(disc) = &disc {
        insert(&mut machine, disc.as_ref())?;
        machine.hardware.drivers.sio2.cards[0] = Some(Card::open(&cache.join("card0.ps2"))?);
    }
    let frames: u64 = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(250);
    let every: u64 = args.get(3).and_then(|n| n.parse().ok()).unwrap_or(100);
    let press = presses(&std::env::var("PS2_PRESS").unwrap_or_default());
    if press.is_empty() {
        machine.hardware.drivers.sio2.pads[0] = None;
    }
    meter::watch();
    let start = std::time::Instant::now();
    for frame in 1..=frames {
        hold(&mut machine, &press, frame);
        machine.frame();
        let wanted = args.get(2).filter(|_| frame % every == 0 || frame + 6 > frames);
        let screen = if wanted.is_some() { Some(machine.hardware.gs.screen()) } else { machine.hardware.gs.next_screen() };
        meter::frame(std::time::Duration::from_micros(16_683), std::time::Duration::ZERO);
        if let (Some(name), Some(screen)) = (wanted, screen) {
            let mut out = format!("P6 {} {} 255\n", screen.width, screen.height).into_bytes();
            out.extend(screen.pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
            std::fs::write(format!("{name}{frame:05}.ppm"), out)?;
        }
        if frame % 50 == 0 {
            let readings = meter::readings();
            println!("{frame:5}  {:.1} ms a frame", meter::summary(&readings).took);
            for row in meter::shown().map(|console| (console.rows)(&readings)).unwrap_or_default() {
                println!("          {:4} {:>5}  {}", row.name, row.value, row.details.join(", "));
            }
        }
    }
    println!("{frames} frames in {:.1} s", start.elapsed().as_secs_f64());
    let share = |part: u64, all: u64| 100.0 * part as f64 / all.max(1) as f64;
    let (_, drivers) = machine.drivers_run();
    println!("main processor: {:.3}% interpreted, {} asked for", share(machine.interpreted(), machine.ee.steps), machine.compiled().0);
    println!("I/O processor: {:.3}% interpreted, {} asked for", share(drivers, machine.iop.steps), machine.drivers_compiled().0);
    Ok(())
}

/// A run of a ROM that nothing was built of: its code is compiled as it is met.
pub struct Run<'a> {
    pub rom: Vec<u8>,
    pub disc: Option<&'a Path>,
    /// Without a window, and for that many frames.
    pub frames: Option<u64>,
    /// Where each frame goes as a picture, `frame-<n>.png`.
    pub pictures: Option<&'a Path>,
    /// The state of the first pad, each from a frame on.
    pub pads: &'a [(u64, ra_asm_platform::pad::State)],
    /// Where the code compiled is kept for the next run.
    pub kept: &'a Path,
}

/// Runs a ROM in a window, or its first frames without one.
pub fn run_rom(run: Run) -> anyhow::Result<()> {
    ra_asm_platform::thread::ahead();
    let mut machine = Machine::new(run.rom);
    let [main, drivers] = if run.frames.is_some() { Beside::new(run.kept)? } else { Beside::shown(run.kept)? };
    machine.compile_with(Box::new(main));
    machine.compile_drivers_with(Box::new(drivers));
    machine.compile_programs_with(Programs::both(run.kept)?);
    plug(&mut machine);
    let Some(frames) = run.frames else {
        load(&mut machine, run.disc)?;
        return play(&mut machine);
    };
    accelerate(&mut machine, false);
    // A run that is looked at changes nothing of the user's.
    if let Some(disc) = run.disc {
        insert(&mut machine, disc)?;
    }
    if let Some(dir) = run.pictures {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    }
    for frame in 1..=frames {
        if let (Some(pad), Some((_, state))) =
            (&mut machine.hardware.drivers.sio2.pads[0], run.pads.iter().rev().find(|(from, _)| *from <= frame))
        {
            pad.buttons = !state.buttons;
            pad.sticks = state.sticks;
        }
        machine.frame();
        machine.hardware.drivers.spu.out.clear();
        let screen = machine.hardware.gs.screen();
        if let Some(dir) = run.pictures {
            std::fs::write(dir.join(format!("frame-{frame:05}.png")), ra_asm_platform::png::encode(&screen))?;
        }
    }
    Ok(())
}

/// The file the console's own settings (its language, its clock's zone) are kept in.
fn settings() -> Option<std::path::PathBuf> {
    ra_asm_platform::host::Directory::user_saves().map(|saves| saves.join("ps2-settings.bin"))
}

/// Puts the disc of the image at `disc` in the tray, if there is one, and the user's memory card
/// for its title in the first socket: a file in a folder a title, as the first console's are. The
/// console has the settings it was left with.
pub fn load(machine: &mut Machine, disc: Option<&Path>) -> anyhow::Result<()> {
    use ra_asm_platform::host::Directory;
    if let Some(kept) = settings().and_then(|path| std::fs::read(path).ok()) {
        machine.hardware.drivers.cdvd.set_settings(&kept);
    }
    if let Some(disc) = disc {
        insert(machine, disc)?;
    }
    let drivers = &mut machine.hardware.drivers;
    if let Some(saves) = Directory::user_saves() {
        let title = drivers.cdvd.title().unwrap_or("bios").replace(['/', '\\', ':'], "_");
        let path = saves.join(title).join("card0.ps2");
        let card = Card::open(&path).with_context(|| format!("cannot open the memory card {}", path.display()))?;
        drivers.sio2.cards[0] = Some(card);
    }
    Ok(())
}

fn insert(machine: &mut Machine, disc: &Path) -> anyhow::Result<()> {
    let inserted = machine.hardware.drivers.cdvd.insert(disc);
    inserted.map_err(|why| anyhow::anyhow!("cannot read the disc {}: {why}", disc.display()))
}

/// Puts a pad in the first port.
fn plug(machine: &mut Machine) {
    machine.hardware.drivers.sio2.pads[0] = Some(ra_asm_platform::ps2::sio2::Pad::default());
}

/// What is held on the pad when: `frame:buttons` and so on, the buttons in hexadecimal.
pub fn presses(text: &str) -> Vec<(u64, u16)> {
    let one = |press: &str| {
        let (frame, buttons) = press.split_once(':')?;
        Some((frame.parse().ok()?, u16::from_str_radix(buttons, 16).ok()?))
    };
    text.split(',').filter_map(one).collect()
}

fn hold(machine: &mut Machine, press: &[(u64, u16)], frame: u64) {
    if let Some(pad) = &mut machine.hardware.drivers.sio2.pads[0] {
        let held = press.iter().filter(|(at, _)| (*at..at + 6).contains(&frame));
        pad.buttons = !held.fold(0, |all, (_, buttons)| all | buttons);
    }
}

/// Runs the machine in a window until it is closed.
pub fn play(machine: &mut Machine) -> anyhow::Result<()> {
    use ra_asm_platform::host::{Audio as _, Input as _, Video as _};
    use ra_asm_platform::ps2::spu2;
    use ra_asm_platform::window::{Shared, Window, windowed};
    let poll = |machine: &mut Machine, window: &mut Shared| {
        if let (Some(pad), Some(state)) = (&mut machine.hardware.drivers.sio2.pads[0], window.pad(0)) {
            pad.buttons = !state.buttons;
            pad.sticks = state.sticks;
        }
    };
    windowed();
    accelerate(machine, true);
    let title = machine.hardware.drivers.cdvd.title().unwrap_or("PlayStation 2 BIOS").to_owned();
    let window = Window::open(&title).context("cannot open a window")?;
    let mut window = Shared(std::rc::Rc::new(std::cell::RefCell::new(window)));
    loop {
        let before = machine.hardware.frames;
        let mut turns = 0u32;
        while machine.hardware.frames == before {
            machine.turn();
            turns += 1;
            // A slow frame still answers the system, and sees a short press.
            if turns & 0xfff == 0 {
                if !window.idle() {
                    return Ok(());
                }
                poll(machine, &mut window);
            }
        }
        poll(machine, &mut window);
        let drive = &mut machine.hardware.drivers.cdvd;
        if std::mem::take(&mut drive.changed)
            && let Some(path) = settings()
            && let Err(why) = std::fs::create_dir_all(path.with_file_name("")).and_then(|()| std::fs::write(&path, drive.settings()))
        {
            eprintln!("ra: the console's settings are not kept: {why}");
        }
        window.play(&std::mem::take(&mut machine.hardware.drivers.spu.out), spu2::RATE);
        if let Some(screen) = machine.hardware.gs.next_screen()
            && !window.present(&screen)
        {
            return Ok(());
        }
    }
}

// endregion

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_nothing_names_is_found_after_the_end_of_another() {
        const JR_RA: u32 = 0x03e0_0008;
        // One that calls 0x8000_1028, one nothing names, then the one that is called.
        let mut words = vec![0x2402_0001, 0x0c00_040a, 0, JR_RA, 0];
        words.extend([0x2402_0002, 0x2442_0001, JR_RA, 0, 0]);
        words.extend([0x2402_0003, JR_RA, 0]);
        let mut word = |at: u32| words.get((at.checked_sub(0x8000_1000)? / 4) as usize).copied();
        let mut found = Functions::default();
        assert_eq!(found.grow(Processor::Main, vec![0x8000_1000], &mut word), 2);
        assert_eq!(found.all[0].entries, [0x8000_1000, 0x8000_100c]);
        found.fill(Processor::Main, &[0x8000_1000], |_| None, &mut word);
        let mut entries: Vec<u32> = found.all.iter().map(|r| r.entry).collect();
        entries.sort_unstable();
        assert_eq!(entries, [0x8000_1000, 0x8000_1014, 0x8000_1028]);
    }

    #[test]
    fn what_a_table_names_is_a_block_of_its_own() {
        const JR_RA: u32 = 0x03e0_0008;
        // A function a table names the middle of, and one behind a branch always taken and what
        // fills the room.
        let code = [0x2402_0001, 0x2402_0002, 0x2402_0003, 0x1000_fffe, 0, PADDING, 0, 0x2402_0004, JR_RA, 0];
        let mut memory = vec![0u8; 0x2_0000];
        for (at, words) in [(0x100, &[0x1_0008u32, 0x1_001c][..]), (0x1_0000, &code[..])] {
            for (to, word) in memory[at..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
                *to = word.to_le_bytes();
            }
        }
        let mut word = |at: u32| memory.as_chunks::<4>().0.get(at as usize / 4).map(|w| u32::from_le_bytes(*w));
        let mut found = Functions::default();
        found.point(&memory);
        assert_eq!(found.pointed, HashSet::from([0x1_0008, 0x1_001c]));
        found.grow(Processor::Main, vec![0x1_0000], &mut word);
        assert_eq!(found.all[0].entries, [0x1_0000, 0x1_0008]);
        assert!(after_end(0x1_001c, &mut word));
        assert!(!after_end(0x1_0008, &mut word));
        found.fill(Processor::Main, &[0x1_0000], |_| None, &mut word);
        assert!(found.at.contains_key(&0x1_001c));
    }

    #[test]
    fn a_program_gone_from_memory_hides_nothing_of_the_next() {
        const JR_RA: u32 = 0x03e0_0008;
        let mut found = Functions::default();
        let at = |words: &[u32], at: u32| words.get((at.checked_sub(0x1_0000)? / 4) as usize).copied();
        found.grow(Processor::Main, vec![0x1_000c], &mut |to| at(&[0, 0, 0, 0x2402_0001, 0x2402_0002, JR_RA, 0], to));
        found.changed();
        // The next has a function behind its first that goes on over where the other's was.
        let words = [JR_RA, 0, 0x2402_0003, 0x2402_0004, JR_RA, 0];
        found.grow(Processor::Main, vec![0x1_0000], &mut |to| at(&words, to));
        found.fill(Processor::Main, &[0x1_0000], |_| None, &mut |to| at(&words, to));
        let last = found.all.last().unwrap();
        assert_eq!((last.entry, last.blocks[0].words.len(), last.blocks[0].end), (0x1_0008, 4, End::Register));
    }

    #[test]
    fn a_function_stands_for_code_that_ran_only_where_all_of_it_was_there() {
        // A function whose second block is another program's by now, and one that ran beside it.
        let word = |at: u32| [0x1040_0002, 0, 0x03e0_0008, 0, 0x03e0_0008, 0].get((at.checked_sub(0x1_0000)? / 4) as usize).copied();
        let mut found = Functions::default();
        found.grow(Processor::Main, vec![0x1_0000], &mut { word });
        let ran = HashMap::from([(0x1_0000, 0x1040_0002), (0x1_0004, 0)]);
        assert!(found.has(0x1_0000, &ran, Some(&mut { word })));
        assert!(!found.has(0x1_0000, &ran, None));
        found.changed();
        assert!(!found.has(0x1_0000, &ran, Some(&mut |at| word(at).filter(|_| at < 0x1_0008))));
        let all: HashMap<u32, u32> = (0x1_0000..0x1_0018).step_by(4).map(|at| (at, word(at).unwrap())).collect();
        assert!(found.has(0x1_0000, &all, None));
    }

    #[test]
    fn a_disc_that_moved_along_is_found_beside_the_executable() {
        let folder = std::env::temp_dir().join(format!("ra-moved-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let exe = folder.join("game.exe");
        assert_eq!(moved("gone/disc.iso", &exe), "gone/disc.iso");
        std::fs::write(folder.join("disc.iso"), []).unwrap();
        assert_eq!(Path::new(&moved("gone/disc.iso", &exe)), folder.join("disc.iso"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn what_is_held_is_read_by_frame() {
        assert_eq!(presses("20:4000,x,30:8"), [(20, 0x4000), (30, 8)]);
    }
}
