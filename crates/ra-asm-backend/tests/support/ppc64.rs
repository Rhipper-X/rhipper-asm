//! What the tests of the 64-bit PowerPC share: a module of IR compiled, assembled with the
//! repository's assembler, and its functions called on the repository's PowerPC interpreter.
//!
//! The program that is run starts with a stub written here: it takes the table of contents
//! from the first function's descriptor, fills the registers a callee must keep with known
//! values, calls each function with its arguments in `r3` to `r10`, keeps `r3` after each call,
//! and at the end writes those results out with the registers a callee must keep, the stack
//! pointer and the table of contents, which the test checks are as they were.

#![allow(dead_code, clippy::doc_markdown)]

use std::fmt::Write;

use ra_asm_as::{Cpu, Object, assemble_source};
use ra_asm_backend::{PowerPc64, compile};
use ra_asm_ppc::disasm::disassemble;
use ra_asm_ppc::run::{Program, Segment, run};

/// Where the program is loaded.
const BASE: u64 = 0x1_0000;
/// The stack pointer the interpreter starts a program with.
const STACK: u64 = 0x7ff0_0000 + 0x10_0000 - 256;
/// The frame the stub makes for its calls.
const FRAME: u64 = 512;

fn magic(register: u64) -> u64 {
    0x5a00_0000_a500_0000 | (register * 0x0001_0101)
}

/// The lines that put a number in a register.
fn number(s: &mut String, reg: u64, value: u64) {
    let part = |shift: u32| value >> shift & 0xffff;
    let _ = writeln!(s, "\tlis\t{reg},{}\n\tori\t{reg},{reg},{}\n\tsldi\t{reg},{reg},32", part(48), part(32));
    let _ = writeln!(s, "\toris\t{reg},{reg},{}\n\tori\t{reg},{reg},{}", part(16), part(0));
}

/// The stub: see the module's documentation.
fn stub(calls: &[(&str, &[u64])]) -> String {
    let first = calls.first().expect("a test calls something").0;
    let mut s = format!("\t.text\n_start:\n\tstdu\t1,-{FRAME}(1)\n");
    let _ = writeln!(s, "\tlis\t12,{first}@ha\n\taddi\t12,12,{first}@l\n\tld\t2,8(12)");
    let _ = writeln!(s, "\tlis\t31,results@ha\n\taddi\t31,31,results@l");
    for r in 14..=30 {
        number(&mut s, r, magic(r));
    }
    for f in [14, 31] {
        number(&mut s, 0, magic(32 + f));
        let _ = writeln!(s, "\tstd\t0,400(1)\n\tlfd\t{f},400(1)");
    }
    for (function, args) in calls {
        assert!(args.len() <= 12, "the stub passes twelve arguments at most");
        for (k, &arg) in args.iter().enumerate() {
            if k < 8 {
                number(&mut s, 3 + k as u64, arg);
            } else {
                number(&mut s, 0, arg);
                let _ = writeln!(s, "\tstd\t0,{}(1)", 48 + 8 * k);
            }
        }
        let _ = writeln!(s, "\tbl\t{function}\n\tnop\n\tstd\t3,0(31)\n\taddi\t31,31,8");
    }
    let mut words = calls.len();
    for r in (14..=30).chain([1, 2]) {
        let _ = writeln!(s, "\tstd\t{r},0(31)\n\taddi\t31,31,8");
        words += 1;
    }
    for f in [14, 31] {
        let _ = writeln!(s, "\tstfd\t{f},0(31)\n\taddi\t31,31,8");
        words += 1;
    }
    // `write(1, results, length)` and `exit(0)`, as the interpreter's system calls.
    let _ = writeln!(s, "\tli\t0,4\n\tli\t3,1\n\tlis\t4,results@ha\n\taddi\t4,4,results@l\n\tli\t5,{}\n\tsc", 8 * words);
    let _ = writeln!(s, "\tli\t0,1\n\tli\t3,0\n\tsc");
    let _ = writeln!(s, "\t.section\t.bss\n\t.align\t3\nresults:\n\t.space\t{}", 8 * words);
    s
}

/// The assembly the back end writes for the modules.
pub(crate) fn assembly(modules: &[&str]) -> String {
    modules.iter().map(|module| compile(module, &PowerPc64).unwrap_or_else(|error| panic!("{error}"))).collect()
}

fn numbered(source: &str) -> String {
    source.lines().enumerate().fold(String::new(), |mut text, (n, line)| {
        writeln!(text, "{:5}  {line}", n + 1).expect("a string takes what is written to it");
        text
    })
}

/// The object the assembler makes of a source.
pub(crate) fn object(source: &str) -> Object {
    assemble_source(Cpu::PPC64_ALTIVEC, source).unwrap_or_else(|error| panic!("the assembler: {error}\n{}", numbered(source)))
}

/// Compiles the modules, calls each function with its arguments, and gives what each left in
/// `r3`.
pub(crate) fn call(modules: &[&str], calls: &[(&str, &[u64])]) -> Vec<u64> {
    let source = stub(calls) + &assembly(modules);
    let object = object(&source);
    let image = object.image(BASE).unwrap_or_else(|error| panic!("the image: {error}\n{}", numbered(&source)));
    // The base of the table of contents, as the image has it.
    let toc = object.sections.iter().position(|section| section.name == ".toc").map(|at| {
        let before: u64 =
            object.sections[..at].iter().fold(BASE, |end, section| end.next_multiple_of(section.align.max(1)) + section.bytes.len() as u64);
        before.next_multiple_of(object.sections[at].align.max(1)) + 0x8000
    });
    let size = image.len() as u64;
    let program =
        Program { entry: BASE, segments: vec![Segment { address: BASE, bytes: image, size, executable: true }], wide: true, mask: None };
    let outcome = run(&program, 20_000_000).unwrap_or_else(|error| panic!("{error}\n{}", numbered(&source)));
    assert_eq!(outcome.exit, Some(0), "the program did not end itself");
    let words: Vec<u64> = outcome.out.as_chunks::<8>().0.iter().map(|&word| u64::from_be_bytes(word)).collect();
    let (results, kept) = words.split_at(calls.len());
    for (n, r) in (14..=30).enumerate() {
        assert_eq!(kept[n], magic(r), "r{r} is not as the caller left it\n{}", numbered(&source));
    }
    assert_eq!(kept[17], STACK - FRAME, "the stack pointer is not as the caller left it");
    assert_eq!(kept[18], toc.unwrap_or(BASE + 0x8000), "the table of contents is not as the caller left it");
    for (n, f) in [14, 31].into_iter().enumerate() {
        assert_eq!(kept[19 + n], magic(32 + f), "f{f} is not as the caller left it");
    }
    results.to_vec()
}

/// Calls one function of a module and checks `r3` after each call.
pub(crate) fn check(module: &str, function: &str, cases: &[(&[u64], u64)]) {
    check_in(&[module], function, cases);
}

pub(crate) fn check_in(modules: &[&str], function: &str, cases: &[(&[u64], u64)]) {
    let calls: Vec<(&str, &[u64])> = cases.iter().map(|(args, _)| (function, *args)).collect();
    let results = call(modules, &calls);
    for ((args, expected), result) in cases.iter().zip(results) {
        assert_eq!(result, *expected, "{function}{args:x?} gave {result:#x}, not {expected:#x}\n{}", assembly(modules));
    }
}

/// The instructions of one function of a module, as the repository's disassembler prints
/// them. Where an instruction waits for a symbol its field is zero.
pub(crate) fn listing(module: &str, function: &str) -> Vec<String> {
    let object = object(&assembly(&[module]));
    let name = format!(".text.{function}");
    let section = object.sections.iter().find(|section| section.name == name).unwrap_or_else(|| panic!("no section {name}"));
    let words = section.bytes.as_chunks::<4>().0.iter().enumerate();
    words
        .map(|(n, &word)| {
            disassemble(u32::from_be_bytes(word), 4 * n as u64).unwrap_or_else(|| format!("{:#010x}", u32::from_be_bytes(word)))
        })
        .collect()
}

/// The message the back end refuses a module with.
pub(crate) fn refusal(module: &str) -> String {
    match compile(module, &PowerPc64) {
        Ok(assembly) => panic!("compiled what it does not take:\n{assembly}"),
        Err(error) => error.to_string(),
    }
}
