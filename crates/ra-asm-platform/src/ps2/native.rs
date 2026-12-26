//! Compiled code for the Emotion Engine: which of a program's code runs often enough to compile,
//! which compiled code still is what the memory holds, and what it calls for as it runs.
//!
//! The unit is a [`Region`]: the instructions reached from one address by the branches that name
//! their targets, up to the calls and the jumps through a register. A run finds them where the
//! interpreter comes by a jump again and again, a [`Compiler`] makes them functions on the core's
//! own registers beside the run, and the machine enters them at the same address from then on, for
//! as long as the memory holds the words they were made from. What a function cannot do it leaves
//! to the interpreter, at the instruction it stands at.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::rc::Rc;

use super::RAM_SIZE;
use super::ee::{Bus as _, Ee};
use super::machine::Hardware;

/// How often the interpreter comes to an address before the code there is compiled.
const HOT: u32 = 24;
/// The most instructions of a region, and how far from its entry they lie.
const LARGEST: usize = 700;
const NEAR: u32 = 0x1_0000;
/// The places of the table in front of the installed code, by the address's words.
const FAST: usize = 1 << 16;

// region What compiled code sees

/// What compiled code reads of the core beside its registers.
pub struct Link {
    /// By page of the address space, where its memory is on this machine for a load and for a
    /// store; zero where an access is the machine's to answer.
    pub reads: *mut u64,
    pub writes: *mut u64,
    /// What [`Self::load`] answered.
    pub value: [u64; 2],
    /// The instructions left to run before the machine is looked at.
    pub left: i32,
    /// The code stopped at an instruction the interpreter must run.
    pub stopped: u32,
    pub hardware: *mut c_void,
    pub load: extern "C" fn(*mut Ee, u32, u32, u32) -> u32,
    pub store: extern "C" fn(*mut Ee, u32, u32, u32, u64, u64) -> u32,
    pub step: extern "C" fn(*mut Ee, u32, u32) -> u32,
    /// The code by address, for one function to go on in the next.
    pub chain: *const Slot,
    /// The machine has to look before other code runs.
    pub pending: u32,
    /// Where the stack was when the code was entered.
    pub way_out: u64,
    /// The instructions [`Self::step`] ran.
    pub stepped: u32,
    /// The mapping of the address space changed under the code.
    pub remapped: bool,
    tables: [Vec<u64>; 2],
    /// The pages the tables have.
    filled: Vec<u32>,
}

impl Default for Link {
    fn default() -> Self {
        let mut tables = [vec![0; 1 << 20], vec![0; 1 << 20]];
        Self {
            reads: tables[0].as_mut_ptr(),
            writes: tables[1].as_mut_ptr(),
            value: [0; 2],
            left: 0,
            stopped: 0,
            hardware: std::ptr::null_mut(),
            load,
            store,
            step,
            chain: std::ptr::null(),
            pending: 0,
            way_out: 0,
            stepped: 0,
            remapped: false,
            tables,
            filled: Vec::new(),
        }
    }
}

impl Link {
    /// Forgets where the pages are.
    pub fn forget(&mut self) {
        for page in self.filled.drain(..) {
            for table in &mut self.tables {
                table[page as usize] = 0;
            }
        }
    }

    fn learn(&mut self, address: u32, store: bool, host: *mut u8) {
        let page = address >> 12;
        self.tables[usize::from(store)][page as usize] = host as u64;
        self.filled.push(page);
    }
}

/// Where each thing compiled code reaches is in an [`Ee`], in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Offsets {
    pub general: usize,
    pub hi: usize,
    pub lo: usize,
    pub float: usize,
    pub accumulator: usize,
    pub control: usize,
    pub condition: usize,
    pub pc: usize,
    pub reads: usize,
    pub writes: usize,
    pub value: usize,
    pub left: usize,
    pub stopped: usize,
    pub load: usize,
    pub store: usize,
    pub step: usize,
    pub chain: usize,
    pub pending: usize,
    pub way_out: usize,
    pub status: usize,
}

/// The code at an address, in the table compiled code looks in for where it goes on.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Slot {
    /// An address of no instruction's where there is none.
    entry: u32,
    /// The bits of the status register the code needs.
    needs: u32,
    code: Option<Code>,
    enter: Option<Enter>,
}

impl Slot {
    const NONE: Self = Self { entry: 1, needs: 0, code: None, enter: None };

    fn of(compiled: &Compiled) -> Self {
        let needs = u32::from(compiled.floats) << 29;
        Self { entry: compiled.entry, needs, code: Some(compiled.code), enter: Some(compiled.enter) }
    }
}

/// The two halves of the run a call of compiled code came from.
///
/// # Safety
/// `ee` is the one [`Native::run`] entered the code with, whose link names the hardware.
unsafe fn both<'a>(ee: *mut Ee) -> (&'a mut Ee, &'a mut Hardware) {
    // SAFETY: the machine lent both to the code for the time it runs and touches neither.
    unsafe {
        let ee = &mut *ee;
        let hardware = &mut *ee.link.hardware.cast::<Hardware>();
        (ee, hardware)
    }
}

/// A load no table answers. Zero when it raises an exception: the core then stands at `site`, for
/// the interpreter to run into it.
extern "C" fn load(ee: *mut Ee, address: u32, size: u32, site: u32) -> u32 {
    // SAFETY: called by the code `Native::run` entered.
    let (ee, hardware) = unsafe { both(ee) };
    let Some(at) = ee.reach(address, size, false) else {
        ee.stand(site);
        return 0;
    };
    ee.link.value[0] = match size {
        1 => u64::from(hardware.read8(at)),
        2 => u64::from(hardware.read16(at)),
        4 => u64::from(hardware.read32(at)),
        8 => hardware.read64(at),
        _ => {
            let value = hardware.read128(at);
            ee.link.value[1] = (value >> 64) as u64;
            value as u64
        }
    };
    if let Some(host) = hardware.page(at, false) {
        ee.link.learn(address, false, host);
    }
    1
}

/// A store no table answers, as [`load`].
extern "C" fn store(ee: *mut Ee, address: u32, size: u32, site: u32, low: u64, high: u64) -> u32 {
    // SAFETY: called by the code `Native::run` entered.
    let (ee, hardware) = unsafe { both(ee) };
    let Some(at) = ee.reach(address, size, true) else {
        ee.stand(site);
        return 0;
    };
    match size {
        1 => hardware.write8(at, low as u8),
        2 => hardware.write16(at, low as u16),
        4 => hardware.write32(at, low as u32),
        8 => hardware.write64(at, low),
        _ => hardware.write128(at, u128::from(low) | u128::from(high) << 64),
    }
    ee.link.pending |= u32::from(!hardware.watch.written.is_empty());
    if let Some(host) = hardware.page(at, true) {
        ee.link.learn(address, true, host);
    }
    1
}

/// One instruction by the interpreter. Zero when the core does not go on at the next one.
extern "C" fn step(ee: *mut Ee, at: u32, word: u32) -> u32 {
    // SAFETY: called by the code `Native::run` entered.
    let (ee, hardware) = unsafe { both(ee) };
    // The vector unit's need nothing of what is around an instruction.
    if ee.vector_step(hardware, word) {
        ee.link.pending |= u32::from(!hardware.watch.written.is_empty());
        return 1;
    }
    ee.stand(at);
    ee.step(hardware);
    // It counts with the block it is in.
    ee.steps -= 1;
    ee.link.stepped += 1;
    // Coprocessor 0 may have let an interrupt in.
    ee.link.pending |= u32::from(word >> 26 == 16 || !hardware.watch.written.is_empty());
    u32::from(ee.straight() && ee.pc == at.wrapping_add(4) && !ee.link.remapped)
}

// endregion

// region The code

/// How a block of a region ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Another block starts at the next instruction.
    Falls(u32),
    Jump(u32),
    Branch {
        taken: u32,
        after: u32,
    },
    /// A jump through a register, and a call: the region ends.
    Register,
    Call,
    /// The interpreter runs the instruction there.
    Leaves(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub start: u32,
    /// The instructions, a branch with the one in its slot last.
    pub words: Vec<u32>,
    pub end: End,
}

/// The code reached from `entry` inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub entry: u32,
    pub blocks: Vec<Block>,
}

impl Region {
    /// The addresses and the words the region was read from.
    pub fn ranges(&self) -> Vec<(u32, Vec<u32>)> {
        self.blocks.iter().filter(|b| !b.words.is_empty()).map(|b| (b.start, b.words.clone())).collect()
    }

    pub fn floats(&self) -> bool {
        self.blocks.iter().flat_map(|b| &b.words).any(|w| matches!(w >> 26, 17 | 49 | 57))
    }

    /// The instruction at `at`.
    pub fn word(&self, at: u32) -> Option<u32> {
        let block = self.blocks.iter().find(|b| at.wrapping_sub(b.start) < 4 * b.words.len() as u32)?;
        block.words.get((at - block.start) as usize / 4).copied()
    }

    /// The addresses of the instructions in the slots of branches.
    pub fn slots(&self) -> HashSet<u32> {
        let ends = self.blocks.iter().filter(|b| matches!(b.end, End::Jump(_) | End::Branch { .. } | End::Register | End::Call));
        ends.map(|b| b.start + 4 * (b.words.len() as u32 - 1)).collect()
    }

    /// Reads the region at `entry`; `None` where the first instruction is already the interpreter's.
    pub fn read(entry: u32, mut word: impl FnMut(u32) -> Option<u32>) -> Option<Self> {
        let mut starts = vec![entry];
        let mut leaders = HashSet::from([entry]);
        let mut slots = HashSet::new();
        let mut runs: HashMap<u32, (Vec<u32>, End)> = HashMap::new();
        let mut count = 0;
        while let Some(start) = starts.pop() {
            let (mut at, mut words) = (start, Vec::new());
            let end = loop {
                let Some(now) = word(at).filter(|_| count < LARGEST) else { break End::Leaves(at) };
                match Class::of(now, at) {
                    Class::Plain => {
                        words.push(now);
                        count += 1;
                        at = at.wrapping_add(4);
                    }
                    Class::Leaves => break End::Leaves(at),
                    Class::Ends(end) => {
                        let slot = word(at.wrapping_add(4)).filter(|&slot| Class::of(slot, at) == Class::Plain && !steps(slot));
                        let Some(slot) = slot else { break End::Leaves(at) };
                        words.extend([now, slot]);
                        count += 2;
                        slots.insert(at.wrapping_add(4));
                        for next in match end {
                            End::Jump(to) => vec![to],
                            End::Branch { taken, after } => vec![taken, after],
                            _ => Vec::new(),
                        } {
                            if next.abs_diff(entry) < NEAR && leaders.insert(next) {
                                starts.push(next);
                            }
                        }
                        break end;
                    }
                }
            };
            runs.insert(start, (words, end));
        }
        // An address a branch goes to in another's slot is no block: the instruction would have two
        // places to go back to. One inside another's run cuts it.
        let mut order: Vec<u32> = runs.keys().copied().filter(|at| *at == entry || !slots.contains(at)).collect();
        order.sort_unstable();
        let mut blocks = Vec::new();
        for &start in &order {
            let (mut words, mut end) = runs.remove(&start)?;
            let branches = matches!(end, End::Jump(_) | End::Branch { .. } | End::Register | End::Call);
            let whole = words.len() as u32 - if branches { 2 } else { 0 };
            let cut = order.iter().copied().find(|&next| next > start && next <= start.wrapping_add(4 * whole) && !(next == start));
            if let Some(cut) = cut
                && (cut - start) / 4 <= whole
                && !words.is_empty()
            {
                words.truncate(((cut - start) / 4) as usize);
                end = End::Falls(cut);
            }
            blocks.push(Block { start, words, end });
        }
        let first = blocks.iter().find(|b| b.start == entry)?;
        let kept = !first.words.is_empty() && !slots.contains(&entry);
        kept.then_some(Self { entry, blocks })
    }
}

/// What a region does with an instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Plain,
    Ends(End),
    Leaves,
}

/// Whether the interpreter runs the instruction from inside compiled code: the ones on coprocessor
/// 0 and VU0, the traps, and those on the amount of the funnel shift.
pub fn steps(word: u32) -> bool {
    let (rs, rt) = (word >> 21 & 31, word >> 16 & 31);
    match word >> 26 {
        0 => matches!(word & 63, 40 | 41 | 48..=54),
        1 => matches!(rt, 8..=14 | 24 | 25),
        16 | 18 | 54 | 62 => true,
        17 => matches!(rs, 2 | 6),
        _ => false,
    }
}

impl Class {
    fn of(word: u32, at: u32) -> Self {
        let (rs, rt) = (word >> 21 & 31, word >> 16 & 31);
        let after = at.wrapping_add(4);
        let taken = after.wrapping_add((i32::from(word as u16 as i16) << 2).cast_unsigned());
        let branch = Self::Ends(End::Branch { taken, after: at.wrapping_add(8) });
        match word >> 26 {
            0 => match word & 63 {
                8 => Self::Ends(End::Register),
                9 => Self::Ends(End::Call),
                1 | 5 | 12..=14 | 21 | 28..=31 | 53 | 55 | 57 | 61 => Self::Leaves,
                _ => Self::Plain,
            },
            1 => match rt {
                0..=3 => branch,
                17 if rs == 0 => Self::Ends(End::Call),
                8..=12 | 14 | 24 | 25 => Self::Plain,
                _ => Self::Leaves,
            },
            2 => Self::Ends(End::Jump(after & 0xf000_0000 | (word & 0x03ff_ffff) << 2)),
            3 => Self::Ends(End::Call),
            4 if rs == rt => Self::Ends(End::Jump(taken)),
            4..=7 | 20..=23 => branch,
            16 if rs == 8 || rs == 16 && word & 63 == 24 => Self::Leaves,
            17 if rs == 8 => branch,
            18 if rs == 8 => Self::Leaves,
            19 | 29 | 48 | 50 | 52 | 53 | 56 | 58..=61 => Self::Leaves,
            _ => Self::Plain,
        }
    }
}

/// A function of compiled code, on the core, and what of its library enters it.
pub type Code = unsafe extern "C" fn(*mut c_void);
pub type Enter = unsafe extern "C" fn(*mut c_void, Code);

/// A region compiled.
pub struct Compiled {
    pub entry: u32,
    pub floats: bool,
    pub ranges: Vec<(u32, Vec<u32>)>,
    pub code: Code,
    pub enter: Enter,
}

/// What makes the regions a run asks for into code, beside the run.
pub trait Compiler {
    fn ask(&mut self, region: Region);
    /// The regions done since the last call.
    fn done(&mut self) -> Vec<Compiled>;
}

/// The words of the RAM that compiled code was made from.
pub struct Watch {
    /// By page, whether it has any.
    pages: Vec<bool>,
    words: Vec<u64>,
    /// The pages where one was written.
    pub written: Vec<u32>,
}

impl Default for Watch {
    fn default() -> Self {
        Self { pages: vec![false; RAM_SIZE as usize >> 12], words: vec![0; RAM_SIZE as usize / 256], written: Vec::new() }
    }
}

impl Watch {
    /// Notes a write of `size` bytes at `at` in the RAM.
    #[inline]
    pub fn write(&mut self, at: u32, size: u32) {
        if self.pages[at as usize >> 12] {
            self.look(at, size);
        }
    }

    fn look(&mut self, at: u32, size: u32) {
        let (first, last) = (at / 4, (at + size - 1) / 4);
        if (first..=last).any(|word| self.words[word as usize / 64] >> (word % 64) & 1 != 0) && !self.written.contains(&(at >> 12)) {
            self.written.push(at >> 12);
        }
    }

    pub fn page(&self, at: u32) -> bool {
        self.pages[at as usize >> 12]
    }
}

struct Installed {
    compiled: Rc<Compiled>,
    /// The pages of the RAM its words are in.
    pages: Vec<u32>,
}

/// The compiled code of a run.
#[derive(Default)]
pub struct Native {
    compiler: Option<Box<dyn Compiler>>,
    /// Everything compiled, by entry: the memory holds one at a time of those at one address.
    known: HashMap<u32, Vec<Rc<Compiled>>>,
    installed: HashMap<u32, Installed>,
    slots: Vec<Slot>,
    /// How often the interpreter came to an address with no code.
    heat: HashMap<u32, u32>,
    asked: HashSet<(u32, u64)>,
    /// The regions asked for and those there are.
    pub wanted: usize,
    pub have: usize,
    /// How often the run entered compiled code.
    pub entered: u64,
}

impl Native {
    pub fn new(compiler: Box<dyn Compiler>) -> Self {
        Self { compiler: Some(compiler), slots: vec![Slot::NONE; FAST], ..Self::default() }
    }

    pub fn on(&self) -> bool {
        self.compiler.is_some()
    }

    /// Takes what the compiler has done.
    pub fn collect(&mut self) {
        let Some(compiler) = &mut self.compiler else { return };
        for compiled in compiler.done() {
            self.have += 1;
            self.heat.remove(&compiled.entry);
            self.known.entry(compiled.entry).or_default().push(Rc::new(compiled));
        }
    }

    /// Runs the code at the core's place, if there is any, for up to `left` instructions: how many
    /// it ran.
    pub fn run(&mut self, ee: &mut Ee, hardware: &mut Hardware, left: i32) -> Option<i32> {
        if !hardware.watch.written.is_empty() {
            self.written(ee, hardware);
        }
        if std::mem::take(&mut ee.link.remapped) {
            self.remapped();
        }
        let at = ee.pc;
        let place = at as usize / 4 % FAST;
        if self.slots[place].entry != at && !self.find(ee, hardware, at) {
            return None;
        }
        let Slot { needs, code: Some(code), enter: Some(enter), .. } = self.slots[place] else { return None };
        if needs != 0 && !ee.floats() {
            return None;
        }
        ee.link.chain = self.slots.as_ptr();
        ee.link.pending = 0;
        ee.link.left = left;
        ee.link.stopped = 0;
        ee.link.hardware = std::ptr::from_mut(hardware).cast();
        // SAFETY: the code was made for the layout of this core, which with the hardware is its
        // alone until it returns.
        unsafe { enter(std::ptr::from_mut(ee).cast(), code) };
        let ran = (left - ee.link.left).max(1);
        ee.stand(ee.pc);
        ee.steps += ran as u64;
        self.entered += 1;
        Some(ran)
    }

    /// Puts the code at `at` in the table, from what is installed, or known and still in memory,
    /// or asks for it once the interpreter has come there often.
    fn find(&mut self, ee: &mut Ee, hardware: &mut Hardware, at: u32) -> bool {
        if let Some(installed) = self.installed.get(&at) {
            self.slots[at as usize / 4 % FAST] = Slot::of(&installed.compiled);
            return true;
        }
        let heat = self.heat.entry(at).or_default();
        *heat += 1;
        let heat = *heat;
        if heat != 1 && heat % HOT != 0 {
            return false;
        }
        let same = |c: &Compiled, ee: &mut Ee, hardware: &mut Hardware| {
            c.ranges.iter().all(|(start, words)| words.iter().zip((*start..).step_by(4)).all(|(&w, at)| ee.code(hardware, at) == Some(w)))
        };
        let found = self.known.get(&at).into_iter().flatten().find(|c| same(c, ee, hardware)).cloned();
        if let Some(compiled) = found {
            self.install(ee, hardware, compiled);
            return true;
        }
        if heat % HOT == 0
            && let Some(compiler) = &mut self.compiler
            && let Some(region) = Region::read(at, |at| ee.code(hardware, at))
        {
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for (start, words) in region.ranges() {
                for word in std::iter::once(start).chain(words) {
                    hash = (hash ^ u64::from(word)).wrapping_mul(0x0100_0000_01b3);
                }
            }
            if self.asked.insert((at, hash)) {
                self.wanted += 1;
                compiler.ask(region);
            }
        }
        false
    }

    fn install(&mut self, ee: &mut Ee, hardware: &mut Hardware, compiled: Rc<Compiled>) {
        let mut pages = Vec::new();
        for (start, words) in &compiled.ranges {
            for at in (*start..).step_by(4).take(words.len()) {
                let Some(at) = ee.place(at).filter(|&at| u64::from(at) < RAM_SIZE) else { continue };
                let (page, word) = (at >> 12, at as usize / 4);
                hardware.watch.words[word / 64] |= 1 << (word % 64);
                if !pages.contains(&page) {
                    pages.push(page);
                }
            }
        }
        for &page in &pages {
            // A store to the page is the machine's from now on.
            if !std::mem::replace(&mut hardware.watch.pages[page as usize], true) {
                ee.link.forget();
            }
        }
        let at = compiled.entry;
        self.heat.remove(&at);
        self.slots[at as usize / 4 % FAST] = Slot::of(&compiled);
        self.installed.insert(at, Installed { compiled, pages });
    }

    /// Takes out the code with words on the pages that were written: what is still in memory comes
    /// back where the run next comes to it.
    fn written(&mut self, _ee: &mut Ee, hardware: &mut Hardware) {
        let written = std::mem::take(&mut hardware.watch.written);
        let gone: Vec<u32> =
            self.installed.iter().filter(|(_, i)| i.pages.iter().any(|page| written.contains(page))).map(|(at, _)| *at).collect();
        self.remove(&gone);
    }

    fn remapped(&mut self) {
        let gone: Vec<u32> = self.installed.keys().copied().filter(|at| at >> 30 != 2).collect();
        self.remove(&gone);
        self.heat.retain(|at, _| at >> 30 == 2);
    }

    fn remove(&mut self, gone: &[u32]) {
        for at in gone {
            self.installed.remove(at);
            self.heat.remove(at);
            let place = &mut self.slots[*at as usize / 4 % FAST];
            if place.entry == *at {
                *place = Slot::NONE;
            }
        }
    }
}

// endregion

#[cfg(test)]
mod tests {
    use super::*;

    const BNE_BACK: u32 = 0x1440_fffd;
    const ADDIU: u32 = 0x2442_ffff;
    const JR_RA: u32 = 0x03e0_0008;
    const SYSCALL: u32 = 0x0000_000c;

    fn region(words: &[u32]) -> Option<Region> {
        Region::read(0x8000_1000, |at| words.get((at.wrapping_sub(0x8000_1000) / 4) as usize).copied())
    }

    #[test]
    fn a_region_has_its_loop_as_a_block_and_ends_at_a_jump_through_a_register() {
        let region = region(&[0, ADDIU, ADDIU, BNE_BACK, 0, JR_RA, 0]).expect("there is code");
        let blocks: Vec<(u32, usize, End)> = region.blocks.iter().map(|b| (b.start - 0x8000_1000, b.words.len(), b.end)).collect();
        let branch = End::Branch { taken: 0x8000_1004, after: 0x8000_1014 };
        assert_eq!(blocks, [(0, 1, End::Falls(0x8000_1004)), (4, 4, branch), (0x14, 2, End::Register)]);
        assert_eq!(region.slots(), HashSet::from([0x8000_1010, 0x8000_1018]));
    }

    #[test]
    fn what_the_interpreter_runs_ends_a_block_and_is_no_region() {
        let region = region(&[ADDIU, SYSCALL]).expect("there is code");
        assert_eq!(region.blocks, [Block { start: 0x8000_1000, words: vec![ADDIU], end: End::Leaves(0x8000_1004) }]);
        assert_eq!(self::region(&[SYSCALL]), None);
    }

    #[test]
    fn a_write_beside_the_code_of_a_page_is_no_change_of_it() {
        let mut watch = Watch::default();
        watch.pages[1] = true;
        watch.words[0x1000 / 256] = 1;
        watch.write(0x1004, 8);
        watch.write(0x2000, 4);
        assert!(watch.written.is_empty());
        watch.write(0x1002, 1);
        assert_eq!(watch.written, [1]);
    }
}
