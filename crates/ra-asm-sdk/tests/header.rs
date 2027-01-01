//! The header against the crate: `include/ra_sdk.h` is written by hand, so its functions, the
//! slots of its table, its error numbers and the sizes it asserts are read back out of it and
//! compared with what the Rust side keeps.

#![cfg(feature = "std")]

use std::collections::BTreeSet;

use ra_asm_sdk::abi::{EXPORTS, SLOTS, VERSION, Vtable};
use ra_asm_sdk::{Device, DirEntry, Error, FrameInfo, Info, MemoryRegion, NAME_MAX, PadInfo, PadState, Region, SoundFormat};

/// The header without its comments.
fn header() -> String {
    let text = include_str!("../include/ra_sdk.h");
    let mut code = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        code.push_str(&rest[..start]);
        let end = rest[start..].find("*/").expect("a comment is closed");
        rest = &rest[start + end + 2..];
    }
    code.push_str(rest);
    code
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The names in `code` that start with `prefix` and are followed by an open parenthesis.
fn called(code: &str, prefix: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut at = 0;
    while let Some(found) = code[at..].find(prefix) {
        let start = at + found;
        let end = start + code[start..].find(|c| !is_name(c)).unwrap_or(code.len() - start);
        let whole = start == 0 || !code[..start].ends_with(is_name);
        if whole && code[end..].trim_start().starts_with('(') {
            names.push(code[start..end].to_string());
        }
        at = end.max(start + 1);
    }
    names
}

#[test]
fn the_header_declares_every_export_and_nothing_else() {
    let declared = called(&header(), "ra_sdk_");
    let unique: BTreeSet<&str> = declared.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), declared.len(), "a function is declared twice");
    let exported: BTreeSet<&str> = EXPORTS.iter().copied().collect();
    assert_eq!(exported.len(), EXPORTS.len(), "an export is listed twice");
    assert_eq!(unique, exported);
}

#[test]
fn the_header_has_the_table_slots_in_order() {
    let code = header();
    let start = code.find("typedef struct ra_sdk_vtable {").expect("the table is declared");
    let end = start + code[start..].find("} ra_sdk_vtable_t;").expect("the table is closed");
    let body = &code[start..end];

    let lead: Vec<&str> = body.lines().skip(1).take(3).map(str::trim).collect();
    assert_eq!(lead, ["uint32_t size;", "uint32_t version;", "void *ctx;"]);

    let mut slots = Vec::new();
    for piece in body.split("(*").skip(1) {
        let name = piece.split(')').next().unwrap();
        assert!(piece[name.len()..].starts_with(")(void *ctx"), "slot {name} takes ctx first");
        slots.push(name);
    }
    assert_eq!(slots, SLOTS);
    assert_eq!(body.matches("int32_t (*").count(), SLOTS.len(), "every slot returns a status");
    assert_eq!(size_of::<Vtable>(), 8 + (1 + SLOTS.len()) * size_of::<usize>());
}

/// The value of `#define name value`, with its parentheses taken off.
fn defined<'a>(code: &'a str, name: &str) -> Option<&'a str> {
    code.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("#define") && words.next() == Some(name)).then(|| words.next().unwrap_or("").trim_matches(['(', ')']))
    })
}

#[test]
fn the_header_has_the_error_numbers() {
    let code = header();
    assert_eq!(defined(&code, "RA_SDK_OK"), Some("0"));
    for error in Error::ALL {
        let value = defined(&code, error.name()).unwrap_or_else(|| panic!("{}", error.name()));
        assert_eq!(value.parse(), Ok(error.code()), "{}", error.name());
    }
    let errors = code.lines().filter(|line| line.contains("(-")).count();
    assert_eq!(errors, Error::ALL.len(), "the header has an error the crate does not");

    assert_eq!(defined(&code, "RA_SDK_VERSION"), Some(format!("{VERSION}u").as_str()));
    assert_eq!(defined(&code, "RA_SDK_NAME_MAX"), Some(NAME_MAX.to_string().as_str()));
}

#[test]
fn the_header_asserts_the_record_sizes() {
    let sizes = [
        ("ra_sdk_info_t", size_of::<Info>()),
        ("ra_sdk_device_t", size_of::<Device>()),
        ("ra_sdk_dir_entry_t", size_of::<DirEntry>()),
        ("ra_sdk_frame_info_t", size_of::<FrameInfo>()),
        ("ra_sdk_sound_format_t", size_of::<SoundFormat>()),
        ("ra_sdk_pad_info_t", size_of::<PadInfo>()),
        ("ra_sdk_pad_state_t", size_of::<PadState>()),
    ];
    let code = header();
    let mut asserted = 0;
    for line in code.lines() {
        let Some(rest) = line.strip_prefix("RA_SDK_STATIC_ASSERT(sizeof(") else { continue };
        let (name, rest) = rest.split_once(") == ").unwrap();
        let size: usize = rest.trim_end_matches(");").parse().unwrap();
        let rust = sizes.iter().find(|(known, _)| *known == name).expect(name).1;
        assert_eq!(size, rust, "{name}");
        asserted += 1;
    }
    assert_eq!(asserted, sizes.len());

    // The two records that hold a pointer have the machine's size, so the header cannot assert
    // them; they are two words, and two words and two halves.
    assert_eq!(size_of::<Region>(), 2 * size_of::<usize>());
    assert_eq!(size_of::<MemoryRegion>(), 2 * size_of::<usize>() + 8);
}
