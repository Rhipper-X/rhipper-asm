use std::collections::{BTreeMap, BTreeSet};

use super::stats::{Counts, There, Why, why};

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
