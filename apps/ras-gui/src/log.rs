//! What the lines of a run are: the title's own text, its BIOS's log, or the engine's.

use ra_asm_platform::psx::boot::{FAILED, MARK};

use crate::engine::From;

/// Why the BIOS stopped, when `line` says it did.
pub(crate) fn failure(from: From, line: &str) -> Option<&str> {
    line.strip_prefix(MARK).filter(|_| from == From::Err)?.strip_prefix(FAILED)
}

/// Whether the title or its BIOS says `line`, not the engine.
pub(crate) fn is_titles(from: From, line: &str) -> bool {
    match from {
        From::Out => !line.trim().is_empty(),
        From::Err => line.starts_with(MARK),
        From::Job => false,
    }
}

/// Whether a title's own `line` reads as a complaint.
pub(crate) fn complains(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    ["error", "timeout", "invalid", "fail", "can't", "cannot"].iter().any(|word| line.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_found_and_the_engines_lines_are_not_the_titles() {
        let line = format!("{MARK}{}", ra_asm_platform::psx::boot::failure(66, 0x391));
        assert!(failure(From::Err, &line).is_some_and(|why| why.contains("SYSTEM.CNF")));
        assert_eq!(failure(From::Out, &line), None);
        assert!(is_titles(From::Err, "bios: showing the logo"));
        assert!(is_titles(From::Out, "VSync: timeout") && complains("VSync: timeout"));
        assert!(!is_titles(From::Err, "ra: 3 of 40 frames took longer than the console's"));
    }
}
