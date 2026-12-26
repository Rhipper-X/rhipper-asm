//! Compiled code on the I/O processor: what differs from the main one. Its registers are words, its
//! memory has no map but the segments, and what a load brings is seen one instruction late.

use std::ffi::c_void;

use super::super::drivers;
use super::super::iop::{Bus as _, Iop};
use super::super::machine::Hardware;
use super::{Class, Core, End, Link, Processor, Watch};

impl Core for Iop {
    const KIND: Processor = Processor::Io;
    const RAM: u64 = drivers::RAM as u64;

    fn link(&mut self) -> &mut Link {
        &mut self.link
    }

    fn pc(&self) -> u32 {
        self.pc
    }

    fn stand(&mut self, address: u32) {
        Self::stand(self, address);
    }

    fn floats(&self) -> bool {
        true
    }

    fn ran(&mut self, instructions: u64) {
        self.steps += instructions;
    }

    fn place(&self, address: u32) -> Option<u32> {
        let at = address & 0x1fff_ffff;
        Some(if at < 0x0080_0000 { at & (drivers::RAM as u32 - 1) } else { at })
    }

    fn code(&self, hardware: &mut Hardware, address: u32) -> Option<u32> {
        let at = self.place(address)?;
        (u64::from(at) < <Self as Core>::RAM || at >> 22 == 0x7f).then(|| hardware.load(at, 4))
    }

    fn watch(hardware: &mut Hardware) -> &mut Watch {
        &mut hardware.drivers.watch
    }
}

/// The two halves of the run a call of compiled code came from.
///
/// # Safety
/// `iop` is the core [`super::Native::run`] entered the code with, whose link names the hardware.
unsafe fn both<'a>(iop: *mut c_void) -> (&'a mut Iop, &'a mut Hardware) {
    // SAFETY: the machine lent both to the code for the time it runs and touches neither.
    unsafe {
        let iop = &mut *iop.cast::<Iop>();
        let hardware = &mut *iop.link.hardware.cast::<Hardware>();
        (iop, hardware)
    }
}

/// Whether the machine has to look before other code runs.
fn looks(iop: &Iop, hardware: &Hardware) -> u32 {
    u32::from(!hardware.drivers.watch.written.is_empty() || iop.interrupted(hardware))
}

/// A load no table answers: zero, with the core at `site`, when it raises an exception.
pub(in super::super) extern "C" fn load(iop: *mut c_void, address: u32, size: u32, site: u32) -> u32 {
    // SAFETY: called by the code `Native::run` entered.
    let (iop, hardware) = unsafe { both(iop) };
    if address & (size - 1) != 0 {
        iop.stand(site);
        return 0;
    }
    let at = address & 0x1fff_ffff;
    iop.link.value[0] = u64::from(hardware.load(at, size));
    if let Some(host) = hardware.page_of_iop(at, false) {
        iop.link.learn(address, false, host);
    }
    1
}

/// A store no table answers, as [`load`].
pub(in super::super) extern "C" fn store(iop: *mut c_void, address: u32, size: u32, site: u32, low: u64, _: u64) -> u32 {
    // SAFETY: called by the code `Native::run` entered.
    let (iop, hardware) = unsafe { both(iop) };
    if address & (size - 1) != 0 {
        iop.stand(site);
        return 0;
    }
    let at = address & 0x1fff_ffff;
    let value = low as u32;
    hardware.store(at, size, if size == 4 { value } else { value & ((1 << (8 * size)) - 1) });
    iop.link.pending |= looks(iop, hardware);
    if let Some(host) = hardware.page_of_iop(at, true) {
        iop.link.learn(address, true, host);
    }
    1
}

/// One instruction by the interpreter. Zero when the core does not go on at the next one.
pub(in super::super) extern "C" fn step(iop: *mut c_void, at: u32, _: u32) -> u32 {
    // SAFETY: called by the code `Native::run` entered.
    let (iop, hardware) = unsafe { both(iop) };
    iop.stand(at);
    iop.step(hardware);
    // It counts with the block it is in.
    iop.steps -= 1;
    iop.link.stepped += 1;
    iop.link.pending |= looks(iop, hardware);
    let on = iop.pc == at.wrapping_add(4);
    // What it loaded is there for the rest of the code, which reads none of it at once.
    iop.stand(iop.pc);
    u32::from(on)
}

/// What a region does with an instruction of the R3000: the words that are none of its are the
/// interpreter's, and so is all that changes the status register, by which a store may reach no
/// memory and an interrupt be let in.
pub(super) fn class(word: u32, at: u32) -> Class {
    let (rs, rt, rd) = (word >> 21 & 31, word >> 16 & 31, word >> 11 & 31);
    match word >> 26 {
        0 => match word & 63 {
            0 | 2..=4 | 6..=9 | 16..=19 | 26 | 27 | 32..=39 | 42 | 43 => Class::of(word, at),
            24 | 25 if rd == 0 => Class::Plain,
            _ => Class::Leaves,
        },
        1 if rt < 2 || rt == 17 && rs == 0 => Class::of(word, at),
        2..=15 | 32..=38 | 40..=43 | 46 => Class::of(word, at),
        16 if rs == 0 => Class::Plain,
        _ => Class::Leaves,
    }
}

/// The register `word` fills one instruction late.
fn late(word: u32) -> Option<u32> {
    let rt = word >> 16 & 31;
    (rt != 0 && (matches!(word >> 26, 32..=38) || word >> 26 == 16 && word >> 21 & 31 == 0)).then_some(rt)
}

/// Whether `word` reads register `n`: any it names as an operand. The halves of a word that is not
/// aligned are made to follow each other, and join in the register.
fn reads(word: u32, n: u32) -> bool {
    let (rs, rt) = (word >> 21 & 31, word >> 16 & 31);
    match word >> 26 {
        0 => rs == n || rt == n,
        2 | 3 | 15 => false,
        4 | 5 | 40..=43 | 46 => rs == n || rt == n,
        16 => rs == 4 && rt == n,
        _ => rs == n,
    }
}

/// Whether the instruction after a load at `at`, or after the branch it is in the slot of, sees what
/// the register held before: the interpreter's to run.
pub(super) fn overtakes(load: u32, after: impl IntoIterator<Item = Option<u32>>) -> bool {
    late(load).is_some_and(|n| after.into_iter().flatten().any(|word| reads(word, n)))
}

/// Where the code goes on after the branch `end`, as far as it says.
pub(super) fn after(end: End) -> [Option<u32>; 2] {
    match end {
        End::Jump(to) => [Some(to), None],
        End::Branch { taken, after } => [Some(taken), Some(after)],
        _ => [None, None],
    }
}

#[cfg(test)]
mod tests {
    use super::super::Region;
    use super::*;

    fn region(words: &[u32]) -> Option<Region> {
        Region::read(Processor::Io, 0x1000, |at| words.get((at.checked_sub(0x1000)? / 4) as usize).copied())
    }

    #[test]
    fn a_read_right_after_a_load_is_the_interpreters() {
        // addiu t1, 1; lw t0, 0(a0); addu t1, t0, zero; jr ra; nop
        let read = region(&[0x2409_0001, 0x8c88_0000, 0x0100_4821, 0x03e0_0008, 0]).expect("a region");
        assert_eq!((read.blocks[0].words.len(), read.blocks[0].end), (1, End::Leaves(0x1004)));
        // With an instruction between, it is code as any.
        let read = region(&[0x2409_0001, 0x8c88_0000, 0, 0x0100_4821, 0x03e0_0008, 0]).expect("a region");
        assert_eq!(read.blocks[0].end, End::Register);
    }

    #[test]
    fn a_load_in_a_slot_counts_for_where_the_branch_goes() {
        // addiu t1, 1; beq a0, zero, +2; lw t0, 0(a0); nop; jr ra; addu v0, t0, zero (the slot)
        let words = [0x2409_0001, 0x1080_0002, 0x8c88_0000, 0, 0x0100_1021, 0x03e0_0008, 0];
        assert_eq!(region(&words).expect("a region").blocks[0].end, End::Leaves(0x1004));
    }

    #[test]
    fn the_status_register_is_the_interpreters_to_change() {
        // addiu t1, 1; mtc0 t1, status
        assert_eq!(region(&[0x2409_0001, 0x4089_6000]).expect("a region").blocks[0].end, End::Leaves(0x1004));
        // The main processor's own words are none of this one's.
        assert_eq!(class(0x7000_0000, 0), Class::Leaves);
        assert_eq!(class(0xdc00_0000, 0), Class::Leaves);
    }
}
