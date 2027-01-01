//! What the tests share: a module of IR compiled for a processor, assembled with the
//! repository's assembler, and its functions called on the repository's SuperH interpreter.
//!
//! The program that is run starts with a stub written here: it fills the registers a callee
//! must keep with known values, calls each function with its arguments in `r4` to `r7`, keeps
//! `r0` and `r1` after each call, and at the end writes those results out with the registers a
//! callee must keep, the stack pointer and `fpscr`, which the test checks are as they were.

#![allow(dead_code, clippy::doc_markdown)]

use std::fmt::Write;

use ra_asm_as::{Cpu, assemble_source};
use ra_asm_backend::{SuperH, compile};
use ra_asm_sh::Sh4;
use ra_asm_sh::run::{Program, Segment, run};

/// Where the program is loaded: the address a Dreamcast program starts at.
const BASE: u64 = 0x8c01_0000;
/// The stack pointer the interpreter starts a program with.
const STACK: u32 = 0x7ff0_0000 + 0x10_0000 - 64;

pub(crate) const TARGETS: [SuperH; 2] = [SuperH::Sh4, SuperH::Sh2];

fn magic(register: u32) -> u32 {
    0x5a00_0000 | (register * 0x0001_0101)
}

/// The stub: see the module's documentation.
fn stub(target: SuperH, calls: &[(&str, &[u32])]) -> String {
    let fpu = target == SuperH::Sh4;
    let mut s = String::from("\t.text\n\t.align 2\n_start:\n\tmov.l\t.Lst_res,r8\n");
    let mut pool = String::from("\t.align 2\n.Lst_res:\n\t.long\tresults\n");
    for r in 9..=14 {
        let _ = writeln!(s, "\tmov.l\t.Lst_m{r},r{r}");
        let _ = writeln!(pool, ".Lst_m{r}:\n\t.long\t{:#x}", magic(r));
    }
    if fpu {
        for r in 12..=15 {
            let _ = writeln!(s, "\tmov.l\t.Lst_f{r},r0\n\tlds\tr0,fpul\n\tfsts\tfpul,fr{r}");
            let _ = writeln!(pool, ".Lst_f{r}:\n\t.long\t{:#x}", magic(16 + r));
        }
    }
    let _ = writeln!(s, "\tbra\t.Lst_go\n\tnop\n{pool}.Lst_go:");
    for (n, (function, args)) in calls.iter().enumerate() {
        assert!(args.len() <= 4, "the stub passes four arguments at most");
        let mut pool = String::new();
        for (k, arg) in args.iter().enumerate() {
            let _ = writeln!(s, "\tmov.l\t.Lc{n}_a{k},r{}", 4 + k);
            let _ = writeln!(pool, ".Lc{n}_a{k}:\n\t.long\t{arg:#x}");
        }
        let _ = writeln!(s, "\tmov.l\t.Lc{n}_f,r0\n\tjsr\t@r0\n\tnop");
        let _ = writeln!(s, "\tmov.l\tr0,@r8\n\tadd\t#4,r8\n\tmov.l\tr1,@r8\n\tadd\t#4,r8");
        let _ = writeln!(s, "\tbra\t.Lc{n}_end\n\tnop\n\t.align 2\n{pool}.Lc{n}_f:\n\t.long\t{function}\n.Lc{n}_end:");
    }
    let mut words = 2 * calls.len();
    for r in 9..=15 {
        let _ = writeln!(s, "\tmov.l\tr{r},@r8\n\tadd\t#4,r8");
        words += 1;
    }
    if fpu {
        for r in 12..=15 {
            let _ = writeln!(s, "\tflds\tfr{r},fpul\n\tsts\tfpul,r0\n\tmov.l\tr0,@r8\n\tadd\t#4,r8");
        }
        let _ = writeln!(s, "\tsts\tfpscr,r0\n\tmov.l\tr0,@r8\n\tadd\t#4,r8");
        words += 5;
    }
    // `write(1, results, length)` and `exit(0)`, as the interpreter's system calls.
    let _ = writeln!(s, "\tmov\t#4,r3\n\tmov\t#1,r4\n\tmov.l\t.Lst_out,r5\n\tmov.l\t.Lst_len,r6\n\ttrapa\t#0");
    let _ = writeln!(s, "\tmov\t#1,r3\n\tmov\t#0,r4\n\ttrapa\t#0\n\t.align 2");
    let _ = writeln!(s, ".Lst_out:\n\t.long\tresults\n.Lst_len:\n\t.long\t{}", 4 * words);
    let _ = writeln!(s, "\t.bss\n\t.align 2\nresults:\n\t.space\t{}\n", 4 * words);
    s
}

/// The assembly the back end writes for the modules.
pub(crate) fn assembly(target: SuperH, modules: &[&str]) -> String {
    modules.iter().map(|module| compile(module, &target).unwrap_or_else(|error| panic!("{target:?}: {error}"))).collect()
}

/// Compiles the modules for the processor, calls each function with its arguments, and gives
/// what each left in `r0` and `r1`.
pub(crate) fn call(target: SuperH, modules: &[&str], calls: &[(&str, &[u32])]) -> Vec<(u32, u32)> {
    let big_endian = target.big_endian();
    let source = stub(target, calls) + &assembly(target, modules);
    let cpu = Cpu::Sh4(Sh4 { big_endian, double: false, pairs: false });
    let numbered = || {
        source.lines().enumerate().fold(String::new(), |mut text, (n, line)| {
            writeln!(text, "{:5}  {line}", n + 1).expect("a string takes what is written to it");
            text
        })
    };
    let object = assemble_source(cpu, &source).unwrap_or_else(|error| panic!("{target:?}: the assembler: {error}\n{}", numbered()));
    let image = object.image(BASE).unwrap_or_else(|error| panic!("{target:?}: the image: {error}\n{}", numbered()));
    let size = image.len() as u64;
    let program = Program { entry: BASE, segments: vec![Segment { address: BASE, bytes: image, size, executable: true }], big_endian };
    let outcome = run(&program, 20_000_000).unwrap_or_else(|error| panic!("{target:?}: {error}\n{}", numbered()));
    assert_eq!(outcome.exit, Some(0), "{target:?}: the program did not end itself");
    let words: Vec<u32> = outcome
        .out
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&word| if big_endian { u32::from_be_bytes(word) } else { u32::from_le_bytes(word) })
        .collect();
    let (results, kept) = words.split_at(2 * calls.len());
    for (n, r) in (9..=14).enumerate() {
        assert_eq!(kept[n], magic(r), "{target:?}: r{r} is not as the caller left it");
    }
    assert_eq!(kept[6], STACK, "{target:?}: the stack pointer is not as the caller left it");
    if target == SuperH::Sh4 {
        for (n, r) in (12..=15).enumerate() {
            assert_eq!(kept[7 + n], magic(16 + r), "{target:?}: fr{r} is not as the caller left it");
        }
        assert_eq!(kept[11], 0, "{target:?}: fpscr is not as the caller left it");
    }
    results.as_chunks::<2>().0.iter().map(|&[r0, r1]| (r0, r1)).collect()
}

/// A 64-bit result: `r0` holds the word at the lower address.
pub(crate) fn wide(target: SuperH, (r0, r1): (u32, u32)) -> u64 {
    if target.big_endian() { u64::from(r0) << 32 | u64::from(r1) } else { u64::from(r1) << 32 | u64::from(r0) }
}

/// Calls one function of a module on each processor and checks `r0` after each call.
pub(crate) fn check(module: &str, function: &str, cases: &[(&[u32], u32)]) {
    for target in TARGETS {
        check_on(target, &[module], function, cases);
    }
}

pub(crate) fn check_on(target: SuperH, modules: &[&str], function: &str, cases: &[(&[u32], u32)]) {
    let calls: Vec<(&str, &[u32])> = cases.iter().map(|(args, _)| (function, *args)).collect();
    let results = call(target, modules, &calls);
    for ((args, expected), (r0, _)) in cases.iter().zip(results) {
        assert_eq!(r0, *expected, "{target:?}: {function}{args:x?} gave {r0:#x}, not {expected:#x}");
    }
}

/// The same for a function that returns 64 bits.
pub(crate) fn check_wide(module: &str, function: &str, cases: &[(&[u32], u64)]) {
    for target in TARGETS {
        check_wide_on(target, &[module], function, cases);
    }
}

pub(crate) fn check_wide_on(target: SuperH, modules: &[&str], function: &str, cases: &[(&[u32], u64)]) {
    let calls: Vec<(&str, &[u32])> = cases.iter().map(|(args, _)| (function, *args)).collect();
    let results = call(target, modules, &calls);
    for ((args, expected), result) in cases.iter().zip(results) {
        let got = wide(target, result);
        assert_eq!(got, *expected, "{target:?}: {function}{args:x?} gave {got:#x}, not {expected:#x}");
    }
}
