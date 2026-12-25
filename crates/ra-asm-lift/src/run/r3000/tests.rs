use std::collections::{BTreeMap, BTreeSet};

use ra_asm_ir::interp::{Memory, Region};

use super::Held;
use super::stats::{Counts, There, Why, why};

/// A kernel in RAM with three lifted functions, and a program that patches the second: the two
/// others stay lifted without the RAM being read again, and the second is lifted again once its
/// bytes are back.
#[test]
fn a_patched_function_leaves_the_others_lifted_and_comes_back_with_its_bytes() {
    let bytes: Vec<u8> = (0..=u8::MAX).collect();
    let kernel = crate::Resident {
        tag: 0,
        start: 0x8000_1000,
        bytes: bytes.clone(),
        functions: BTreeMap::from([
            (0x8000_1000, vec![(0x8000_1000, 0x8000_1020)]),
            (0x8000_1040, vec![(0x8000_1040, 0x8000_1050), (0x8000_1060, 0x8000_1070)]),
            (0x8000_1080, vec![(0x8000_1080, 0x8000_10a0)]),
        ]),
        continuations: BTreeSet::new(),
    };
    let mut memory = Memory::new();
    memory.add_region(Region::owned(0x8000_0000, 0x2000, "ram"));
    memory.write(0x8000_1000, &bytes).unwrap();
    let mut held = Held::new(&mut memory, &kernel);
    let entries = [0x8000_1000, 0x8000_1040, 0x8000_1080];
    let lifted = |held: &mut Held, memory: &mut Memory| entries.map(|at| held.holds(memory, &kernel, at));
    assert_eq!(lifted(&mut held, &mut memory), [true; 3]);

    // A write between the second's blocks, and one to the kernel's data between its functions,
    // change no function's bytes.
    memory.write_u32(0x8000_1050, 0xdead_beef).unwrap();
    memory.write_u32(0x8000_1030, 0xdead_beef).unwrap();
    assert_eq!(lifted(&mut held, &mut memory), [true; 3]);
    assert_eq!(held.functions.len(), 3);

    // The patch of the second's last block.
    let patch = 0x8000_1064;
    let was = memory.read_u32(patch).unwrap();
    memory.write_u32(patch, 0x0800_0000).unwrap();
    assert_eq!(lifted(&mut held, &mut memory), [true, false, true]);
    assert_eq!(held.functions, [(0x8000_1000, true), (0x8000_1040, false), (0x8000_1080, true)].into_iter().collect());

    // The program puts the kernel's bytes back.
    memory.write_u32(patch, was).unwrap();
    assert_eq!(lifted(&mut held, &mut memory), [true; 3]);
}

/// A made program at `0x8001_0000` with two lifted functions, `0x8001_0000..0x8001_0020` and
/// `0x8001_0040..0x8001_0060`, and code after them the lift found no function in.
fn program() -> crate::Resident {
    crate::Resident {
        tag: 0,
        start: 0x8001_0000,
        bytes: vec![0; 0x100],
        functions: BTreeMap::from([(0x8001_0000, vec![(0x8001_0000, 0x8001_0020)]), (0x8001_0040, vec![(0x8001_0040, 0x8001_0060)])]),
        continuations: BTreeSet::new(),
    }
}

/// A program compiled a few functions at a time: once it has more, those it had are still the
/// RAM's, and a write to one that came later is seen.
#[test]
fn a_program_that_grew_holds_its_functions_old_and_new() {
    let mut part = program();
    part.bytes = (0..=u8::MAX).collect();
    let later = part.functions.remove(&0x8001_0040).unwrap();
    let mut memory = Memory::new();
    memory.add_region(Region::owned(0x8001_0000, 0x1000, "ram"));
    memory.write(0x8001_0000, &part.bytes).unwrap();
    let mut held = Held::new(&mut memory, &part);
    assert!(held.holds(&mut memory, &part, 0x8001_0000));

    part.functions.insert(0x8001_0040, later);
    held.grew(&mut memory, &part);
    assert!(held.holds(&mut memory, &part, 0x8001_0000));
    assert!(held.holds(&mut memory, &part, 0x8001_0040));
    memory.write_u32(0x8001_0044, 0xdead_beef).unwrap();
    assert!(!held.holds(&mut memory, &part, 0x8001_0040), "the write landed in it");
    assert!(held.holds(&mut memory, &part, 0x8001_0000));
}

/// The stats of a run of the made program over the processor: one run from code of each reason,
/// each with its count of instructions, and the crossings each way, the most first.
#[test]
fn the_stats_count_the_processors_instructions_by_why_each_was_not_compiled() {
    let part = program();
    let at = |holds, same| [There { part: &part, holds, same }];
    // The first function, written over since the lift: its entry holds other bytes.
    let patched = why(&at(false, false), None, 0x8001_0000);
    // The second, entered past its entry.
    let middle = why(&at(true, true), None, 0x8001_0048);
    // Code of the program in no function.
    let unfound = why(&at(true, true), None, 0x8001_0080);
    // Over the program, code it does not have; and RAM no program the port has lies in.
    let over = why(&at(true, false), None, 0x8001_0090);
    let loaded = why(&[], None, 0x8010_0000);
    // The image's code with no function there, and a function of it the processor took.
    let image = why(&[], Some(false), 0xbfc0_0100);
    let taken = why(&at(true, true), None, 0x8001_0040);
    assert_eq!(
        [patched, middle, unfound, over, loaded, image, taken],
        [Why::Patched, Why::Middle, Why::Unfound, Why::Loaded, Why::Loaded, Why::Unfound, Why::Taken]
    );

    let mut counts = Counts::default();
    for (entry, why, instructions) in [
        (0x8001_0000, patched, 300),
        (0x8001_0048, middle, 4000),
        (0x8001_0080, unfound, 50),
        (0x8010_0000, loaded, 1000),
        (0x8001_0040, taken, 2),
    ] {
        counts.start(entry, why);
        counts.add(entry, instructions / 2);
        counts.add(entry, instructions - instructions / 2);
    }
    for into in [true, true, true, false, false] {
        counts.cross(into);
    }
    let (total, most) = counts.report(4);
    assert_eq!(total, 5352);
    assert_eq!(
        most,
        [
            (0x8001_0048, 4000, Some(Why::Middle)),
            (0x8010_0000, 1000, Some(Why::Loaded)),
            (0x8001_0000, 300, Some(Why::Patched)),
            (0x8001_0080, 50, Some(Why::Unfound)),
        ]
    );
    assert_eq!(counts.crossings, [3, 2]);
    assert_eq!(Why::Middle.name(), "entered in the middle");
}

/// Two threads that wait in one call of the kernel's are at the same address: a handler that
/// goes there with the stack of the thread it was taken in returns to it, and with the other's
/// it switches to that one.
#[test]
fn a_switch_between_threads_at_one_address_is_no_return() {
    let taken = super::Taken { returns: [Some(0x8000_0654), None], sp: 0x801f_ff00 };
    assert!(taken.goes_on(0x8000_0654, 0x801f_ff00));
    assert!(!taken.goes_on(0x8000_0654, 0x801e_ff00), "the other thread's stack");
    assert!(!taken.goes_on(0x8000_0658, 0x801f_ff00), "another address");
}

/// A kernel's stub is an address made in a register, a jump through it and an empty slot, and
/// nothing else is.
#[test]
fn a_stub_is_an_address_and_a_jump_to_it() {
    // lui $t0, 0; addiu $t0, $t0, 0x5c4; jr $t0; nop
    let words = [0x3c08_0000, 0x2508_05c4, 0x0100_0008, 0];
    assert_eq!(super::stub(words), Some((8, 0x5c4)));
    // The low half is signed for `addiu` and not for `ori`.
    assert_eq!(super::stub([0x3c08_8001, 0x2508_fffc, 0x0100_0008, 0]), Some((8, 0x8000_fffc)));
    assert_eq!(super::stub([0x3c08_8001, 0x3508_fffc, 0x0100_0008, 0]), Some((8, 0x8001_fffc)));
    // Another register jumped through, a full slot, a call.
    for (n, word) in [(2, 0x0120_0008), (3, 0x2508_0001), (2, 0x0100_f809)] {
        let mut other = words;
        other[n] = word;
        assert_eq!(super::stub(other), None);
    }
}
