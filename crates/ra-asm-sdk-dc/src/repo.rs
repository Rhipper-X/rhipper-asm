//! What the rest of the repository already says about the console, for the tests: the source of
//! the emulated machine and of the loader, read as text, so a test can hold this crate's numbers
//! against theirs without a dependency on either.

use std::string::String;

/// The emulated machine's source.
pub(crate) const PLATFORM: &str = include_str!("../../ra-asm-platform/src/dreamcast.rs");
/// The loader's source.
pub(crate) const FORMAT: &str = include_str!("../../ra-asm-format/src/dreamcast.rs");
/// The fixture program, linked for the console.
pub(crate) const HELLO_ELF: &[u8] = include_bytes!("../../../testdata/dc/hello.elf");

/// A number as the source writes it: hexadecimal, binary or decimal, with its underscores.
fn number(text: &str) -> u64 {
    let digits: String = text.trim().chars().filter(|c| *c != '_').collect();
    let parsed = if let Some(hex) = digits.strip_prefix("0x") {
        u64::from_str_radix(hex, 16)
    } else if let Some(binary) = digits.strip_prefix("0b") {
        u64::from_str_radix(binary, 2)
    } else {
        digits.parse()
    };
    parsed.unwrap_or_else(|_| panic!("`{text}` is no number"))
}

/// The value of the constant `name` in `source`: a number, or one number shifted by another.
pub(crate) fn constant(source: &str, name: &str) -> u64 {
    let start = source.find(&std::format!("const {name}: ")).unwrap_or_else(|| panic!("no constant {name}"));
    let item = &source[start..];
    let value = &item[item.find('=').unwrap() + 1..item.find(';').unwrap()];
    match value.split_once("<<") {
        Some((left, right)) => number(left) << number(right),
        None => number(value),
    }
}

/// The start of the block of registers `name` in the machine's list of them.
pub(crate) fn block(source: &str, name: &str) -> u64 {
    let opening = std::format!("Block::new(\"{name}\", ");
    let start = source.find(&opening).unwrap_or_else(|| panic!("no block {name}")) + opening.len();
    let rest = &source[start..];
    number(&rest[..rest.find(',').unwrap()])
}

#[test]
fn the_reader_reads_the_forms_the_source_uses() {
    assert_eq!(constant(PLATFORM, "ISTNRM"), 0x005f_6900);
    assert_eq!(constant(PLATFORM, "RENDER_DONE"), 0b111);
    assert_eq!(constant(PLATFORM, "MAPLE_DMA"), 1 << 12);
    assert_eq!(constant(PLATFORM, "GET_CONDITION"), 9);
    assert_eq!(block(PLATFORM, "pvr"), 0x005f_8000);
}
