//! What a PlayStation's kernel says of its start and of what stopped it: the stages it writes to
//! the POST display of a development board, and the numbers it hands its failure functions, in
//! words. Each is a line on stderr that starts with [`MARK`]; one that says a run failed has
//! [`FAILED`] after it.

use std::sync::{Mutex, PoisonError};

/// How a line of the kernel's log starts.
pub const MARK: &str = "bios: ";
/// What follows [`MARK`] in a line that says why the console stopped.
pub const FAILED: &str = "failed: ";

/// The stage a kernel's start is at, by the number it shows. The functions it calls show numbers
/// of their own on the same display: a stage counts when it is the one after the last.
#[derive(Default)]
pub(super) struct Stages(u8);

impl Stages {
    /// The words of the stage `value` starts, when it starts one.
    pub(super) fn show(&mut self, value: u8) -> Option<&'static str> {
        if value != self.0 + 1 {
            return None;
        }
        let words = match value {
            1 => "power on",
            2 => "copying the kernel into RAM",
            3 => "setting up the kernel's calls",
            4 => "installing the kernel's devices",
            5 => "the kernel is up",
            6 => "setting up memory, events and threads",
            7 => "showing the logo",
            8 => "starting the CD drive",
            9 => "reading the disc's SYSTEM.CNF",
            _ => return None,
        };
        self.0 = value;
        Some(words)
    }
}

/// Writes a line of the kernel's log. The kernel tries a read that failed again: the same line
/// twice in a row is written once.
pub fn say(line: &str) {
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if *last != line {
        eprintln!("{MARK}{line}");
        line.clone_into(&mut last);
    }
}

/// What `SystemErrorBootOrDiskFailure(kind, code)` is told: `B` for the boot, `D` for the disc.
#[must_use]
pub fn failure(kind: u32, code: u32) -> String {
    let words = match (kind as u8, code) {
        (b'B', 0x385) => "the logo or the menu stopped with an error",
        (b'B', 0x386) => "the boot stopped before it read the disc",
        (b'B', 0x387) => "SYSTEM.CNF could not be opened",
        (b'B', 0x388) => "the kernel could not be set up as SYSTEM.CNF asks",
        (b'B', 0x389) => "an error stopped the load of the game's program",
        (b'B', 0x38a) => "the game's program could not be loaded: the disc has no such file, or it is no program",
        (b'B', 0x38b) => "the game's program stopped with an error",
        (b'B', 0x38c) => "the game's program ended and returned to the BIOS",
        (b'B', 0x38d) => "the disc's licence data is not what the BIOS expects",
        (b'B', 0x38f) => "SYSTEM.CNF could not be read",
        (b'B', 0x390) => "SYSTEM.CNF could not be understood",
        (b'B', 0x391) => "the disc has no SYSTEM.CNF, and starting PSX.EXE failed",
        (b'B', 0x399) => "the CD drive could not be started, or the disc's file system could not be read",
        (b'D', 11) => "the CD drive took no read command",
        (b'D', 12) => "the CD drive could not read a sector",
        (b'D', 22) => "the CD drive reported an error during a read",
        (b'D', 23) => "the CD drive ran out of data during a read",
        (b'D', 31) => "the CD drive did not answer",
        (b'D', 32) => "the CD drive answered with an error",
        (b'D', 0x38b) => "the CD drive refused the check before the game's start",
        _ => "a failure this log has no words for",
    };
    let letter = char::from(kind as u8);
    let letter = if letter.is_ascii_graphic() { letter } else { '?' };
    format!("{FAILED}{words} (code {letter} {code:#x})")
}

/// The exception no handler of the program's or the kernel's took: the kernel stays in a loop.
#[must_use]
pub fn unresolved(cause: u32, epc: u32, ra: u32) -> String {
    let words = match (cause >> 2) & 0x1f {
        0 => "an interrupt nobody handled",
        4 => "a load from a bad address",
        5 => "a store to a bad address",
        6 => "a jump to an address with no code",
        7 => "a load from an address with nothing there",
        8 => "a system call the kernel has not",
        9 => "a breakpoint",
        10 => "an instruction the processor has not",
        11 => "a coprocessor that is switched off",
        12 => "an addition that overflowed",
        _ => "an exception",
    };
    format!("{FAILED}{words}, at {epc:#010x}, called from about {ra:#010x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_boot_shows_its_stages_once_and_in_order() {
        let mut stages = Stages::default();
        // The device setup between the fourth stage and the fifth counts from one again.
        let shown = [1, 2, 3, 4, 1, 1, 2, 2, 3, 4, 5, 6, 5, 6, 7, 8, 9, 15, 1, 2];
        assert_eq!(shown.into_iter().filter(|&n| stages.show(n).is_some()).count(), 9);
    }

    #[test]
    fn a_failure_keeps_its_number() {
        assert!(failure(66, 0x38a).ends_with("(code B 0x38a)"));
        assert!(failure(68, 0x7777).contains("no words for"));
        assert!(unresolved(4 << 2, 0x8001_0000, 0).contains("a load from a bad address, at 0x80010000"));
    }
}
