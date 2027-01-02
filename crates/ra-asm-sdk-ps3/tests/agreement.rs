//! This crate's numbers against the repository's own kernel of the console, and its three forms
//! of the calls (the table, the assembly and the header) against each other. The kernel keeps its
//! numbers private, so these tests read its source text and compare.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use ra_asm_sdk_ps3::{CALLS, HEADER, HEAP, MEMORY, RUNTIME, START, THREAD, call, error};

/// The text of a source file of the repository; a checkout may have either line ending.
fn source(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display())).replace("\r\n", "\n")
}

#[test]
fn every_call_has_the_number_the_kernel_answers_by_that_name() {
    // Each line of the kernel's table of names is `N => "name",`, or `N | M => "name",`.
    let text = source("crates/ra-asm-platform/src/ps3/calls.rs");
    let mut theirs: BTreeMap<String, Vec<u16>> = BTreeMap::new();
    for line in text.lines() {
        let Some((numbers, name)) = line.trim().split_once(" => \"") else { continue };
        let numbers: Option<Vec<u16>> = numbers.split(" | ").map(|number| number.parse().ok()).collect();
        if let (Some(numbers), Some(name)) = (numbers, name.strip_suffix("\",")) {
            theirs.insert(name.to_owned(), numbers);
        }
    }
    assert!(theirs.len() > 80, "the table was read");
    for call in call::ALL {
        let numbers = theirs.get(call.name).unwrap_or_else(|| panic!("the kernel names no {}", call.name));
        assert!(numbers.contains(&call.number), "{} is {} here and {numbers:?} there", call.name, call.number);
    }
}

#[test]
fn every_error_is_the_kernels() {
    let text = source("crates/ra-asm-platform/src/ps3/kernel.rs");
    let body = text.split_once("pub mod errors {\n").expect("the kernel names its errors").1.split_once("\n}").unwrap().0;
    let theirs: BTreeMap<&str, u32> = body
        .lines()
        .filter_map(|line| line.trim().strip_prefix("pub const ")?.trim_end_matches(';').split_once(": u32 = 0x"))
        .map(|(name, value)| (name, u32::from_str_radix(&value.replace('_', ""), 16).unwrap()))
        .collect();
    assert!(theirs.len() > 20, "the errors were read");
    for (name, value) in error::ALL {
        assert_eq!(theirs.get(name), Some(value), "{name}");
    }
    assert!(error::failed(u64::from(error::EBUSY)) && !error::failed(0));
}

#[test]
fn the_assembly_has_a_function_for_every_call_and_no_other() {
    let lines: Vec<&str> = CALLS.lines().map(|line| line.split('#').next().unwrap().trim()).collect();
    for call in call::ALL {
        let descriptor = format!("{}:", call.name);
        let described = lines.iter().find(|line| line.starts_with(&descriptor)).unwrap_or_else(|| panic!("no descriptor of {}", call.name));
        assert!(described.ends_with(&format!(".quad .{}, .TOC.@tocbase, 0", call.name)), "{described}");
        let code = lines.iter().position(|line| *line == format!(".{}:", call.name)).unwrap_or_else(|| panic!("no code of {}", call.name));
        let number: Vec<&str> = lines[code + 1].split_whitespace().collect();
        assert_eq!(number, ["li", "11,", &call.number.to_string()], "{}", call.name);
        assert_eq!((lines[code + 2], lines[code + 3]), ("sc", "blr"), "{}", call.name);
    }
    assert_eq!(lines.iter().filter(|line| **line == "sc").count(), call::ALL.len());
    // The start code ends the process by the same number.
    assert!(START.contains(&format!("li      11, {}", call::sys_process_exit.number)));
    assert!(START.contains(&format!("li      11, {}", call::sys_memory_allocate.number)));
}

#[test]
fn the_header_declares_every_call_with_its_arguments() {
    for call in call::ALL {
        let start = HEADER.find(&format!(" {}(", call.name)).unwrap_or_else(|| panic!("the header has no {}", call.name));
        let arguments = HEADER[start..].split_once('(').unwrap().1.split_once(");").unwrap().0;
        let count = if arguments == "void" { 0 } else { arguments.split(',').count() };
        assert_eq!(count, call.params.len(), "{}({arguments})", call.name);
        for param in call.params {
            assert!(arguments.contains(param.name), "{} has no `{}` in ({arguments})", call.name, param.name);
        }
    }
    let runtime = [THREAD, HEAP, MEMORY].map(functions).concat();
    assert_eq!(runtime.len(), 8);
    for name in &runtime {
        assert!(HEADER.contains(&format!(" {name}(")) || HEADER.contains(&format!(" *{name}(")), "the header has no {name}");
    }
    assert_eq!(HEADER.matches(");").count(), call::ALL.len() + runtime.len() + 1, "the functions, and `main` in the comment");
    for (name, value) in error::ALL {
        assert!(HEADER.contains(&format!("#define RA_PS3_{name} {value:#010x}u")), "{name}");
    }
    assert_eq!(HEADER.matches("#define RA_PS3_E").count(), error::ALL.len());
}

/// The names a source lets others call.
fn functions(source: &str) -> Vec<&str> {
    source.lines().filter_map(|line| line.trim().strip_prefix(".global ")).flat_map(|names| names.split(", ")).collect()
}

#[test]
fn the_runtime_makes_no_call_by_a_number_that_has_no_name() {
    let mut count = 0;
    for (file, source) in RUNTIME {
        let lines: Vec<&str> = source.lines().map(|line| line.split('#').next().unwrap().trim()).collect();
        for pair in lines.windows(2).filter(|pair| pair[1] == "sc") {
            let number = pair[0].split_once("li      11, ").and_then(|(_, number)| number.parse().ok());
            assert!(call::ALL.iter().any(|call| Some(call.number) == number), "{file}: {}", pair[0]);
            count += 1;
        }
    }
    assert_eq!(count, call::ALL.len() + 4, "the calls' own, two of the start code, two of the heap");
}
